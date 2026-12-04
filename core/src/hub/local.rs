use anyhow::{Result, anyhow};
use crossbeam_channel::{RecvTimeoutError, unbounded};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime};

use secmon::logging::vprintln;
use secmon::models::hub::{
    ClientCommand, ClientResponse, HubStateMutex, Node, UNIX_KEEPALIVE_INTERVAL,
};
use secmon::models::node::NodeUpdate;
use secmon::models::packet::{Request, Response};
use secmon::traits::iosered::IOSerialized;

/// Returns the result of finding nodes based on a query string.
///
/// If `query` matches some group, then return all nodes in the group.
///
/// Otherwise, return nodes that match serial, address, or hostname.
fn find_nodes(query: String, hub_state: &HubStateMutex) -> ClientResponse {
    let guard = hub_state.lock().unwrap();
    let (_, ref nodes, _) = *guard;

    let has_group = nodes
        .iter()
        .any(|(node, _)| node.group.as_ref() == Some(&query));

    ClientResponse::Nodes(
        nodes
            .iter()
            .map(|(node, _)| node)
            .filter(|node| match has_group {
                true => node.group.as_ref() == Some(&query),
                false => {
                    node.serial.to_string() == query
                        || node.address.to_string().split(":").next() == Some(&query)
                        || node.hostname == query
                }
            })
            .cloned()
            .collect::<Vec<Node>>(),
    )
}

/// Handles forwarding a raw command to a given node, and relaying the node's response.
///
/// Note: Hub doesn't set expire time, or execute timeout for a command. These should be
/// handled by client and node. Hub would only act as a data transporter.
fn handle_raw_command(
    mut stream: &UnixStream,
    (serial, command, expire_time): (u32, Request, Option<SystemTime>),
    hub_state: &HubStateMutex,
) -> Result<()> {
    let guard = hub_state.lock().unwrap();
    let (_, ref nodes, _) = *guard;

    if let Some((_, sender)) = nodes.iter().find(|(node, _)| node.serial == serial) {
        if sender.is_none() {
            stream.write(&ClientResponse::RawResponse(Response::NodeDisconnected))?;
            return Ok(());
        }

        let (resp_s, resp_r) = unbounded::<Response>();
        if let Err(e) = sender
            .as_ref()
            .unwrap()
            .send((command, resp_s, expire_time))
        {
            drop(guard);
            stream.write(&ClientResponse::Error(format!("{e}")))?;
            return Ok(());
        }
        drop(guard);

        // note: `resp_r.recv()` can fail when hub/remote ignore the command and `continue`
        //       which drops `resp_s` and closes the channel

        loop {
            match resp_r.recv_timeout(Duration::from_secs(UNIX_KEEPALIVE_INTERVAL)) {
                Ok(response) => {
                    let is_streaming = secmon::utils::is_streaming_response(&response);
                    stream.write(&ClientResponse::RawResponse(response))?;
                    if !is_streaming {
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    stream.write(&ClientResponse::RawResponse(Response::NodeDisconnected))?;
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    stream.write(&ClientResponse::KeepAlive)?;
                }
            }
        }
    } else {
        drop(guard);
        stream.write(&ClientResponse::NodeNotFound)?;
    }

    Ok(())
}

/// Main thread function for a single local client connection.
///
/// This is a blocking function and does not exit unless interrupted.
fn thread_main(mut stream: UnixStream, hub_state: HubStateMutex) -> Result<()> {
    loop {
        let command = stream.read::<ClientCommand>()?;
        println!("Received {command}");

        match command {
            ClientCommand::Subscribe => {
                let (s, r) = unbounded::<(u32, NodeUpdate)>();

                let mut guard = hub_state.lock().unwrap();
                let (_, _, ref mut subscribers) = *guard;
                subscribers.push(s);
                drop(guard);

                loop {
                    match r.recv_timeout(Duration::from_secs(UNIX_KEEPALIVE_INTERVAL)) {
                        Ok((serial, data)) => stream.write(&ClientResponse::NodeUpdate {
                            node_serial: serial,
                            data,
                        })?,
                        Err(e @ RecvTimeoutError::Disconnected) => {
                            // catastrophic failure from `remote.rs` if `r.recv()` fails
                            return Err(anyhow!(e));
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            // check whether client is still connected
                            stream.write(&ClientResponse::KeepAlive)?;
                        }
                    }
                }

                // no need to try to remove subscriber
                // remote would remove zombie subscribers automatically
            }
            ClientCommand::ListNodes => {
                let guard = hub_state.lock().unwrap();
                let (_, ref nodes, _) = *guard;
                let nodes =
                    ClientResponse::Nodes(nodes.iter().map(|(node, _)| node.clone()).collect());
                drop(guard);
                stream.write(&nodes)?;
            }
            ClientCommand::FindNodes { query } => {
                let resp = find_nodes(query, &hub_state);
                stream.write(&resp)?;
            }
            ClientCommand::RawCommand {
                node_serial: serial,
                command,
                expire_time,
            } => {
                handle_raw_command(&stream, (serial, command, expire_time), &hub_state)?;
            }
        }
    }
}

/// Main function listening for incoming local client connections.
///
/// This is a blocking function and does not exit unless interrupted.
pub fn main(listener: UnixListener, hub_state: HubStateMutex) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let hub_state: HubStateMutex = Arc::clone(&hub_state);

                thread::spawn(move || {
                    if let Err(e) = thread_main(stream, hub_state) {
                        // this is triggered whenever client disconnect
                        // which is almost always "failed to fill buffer"
                        // so we use `vprintln` instead of `eprintln`
                        vprintln!("Error while handling local connection: {e}");
                    }
                });
            }
            Err(e) => {
                eprintln!("Error accepting local connection: {e}");
            }
        };
    }
}
