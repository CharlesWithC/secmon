use anyhow::{Result, anyhow};
use crossbeam_channel::{RecvTimeoutError, unbounded};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;
use std::thread;

use secmon::logging::vprintln;
use secmon::models::hub::{
    ClientRequest, ClientResponse, ClientResponseError, HubStateMutex, Node,
    UNIX_KEEPALIVE_INTERVAL,
};
use secmon::models::node::NodeUpdate;
use secmon::models::packet::{ExecPayload, ExecStatus, ExecUpdatePayload};
use secmon::traits::iosered::IOSerialized;

/// Handles `ClientRequest::ListNodes`. Returns nodes identified by `query`.
///
/// If `query` matches some group, then returns all nodes in the group.
///
/// Otherwise, returns nodes that match serial, address, or hostname.
fn list_nodes(query: Option<String>, hub_state: &HubStateMutex) -> ClientResponse {
    let guard = hub_state.lock().unwrap();
    let (_, ref nodes, _) = *guard;

    let Some(query) = query else {
        return ClientResponse::Nodes(
            nodes
                .iter()
                .map(|(node, _)| node)
                .cloned()
                .collect::<Vec<Node>>(),
        );
    };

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

/// Handles `ClientRequest::Execute` and relays `(ExecStatus, ExecUpdatePayload)`.
///
/// This is a blocking function and does not exit until command execution completes.
fn node_execute(
    mut stream: &UnixStream,
    (node_serial, payload): (u32, ExecPayload),
    hub_state: &HubStateMutex,
) -> Result<()> {
    let guard = hub_state.lock().unwrap();
    let (_, ref nodes, _) = *guard;

    let Some((_, sender)) = nodes.iter().find(|(node, _)| node.serial == node_serial) else {
        drop(guard);
        stream.write(&ClientResponse::Error(ClientResponseError::NodeNotFound))?;
        return Ok(());
    };

    let Some(sender) = sender else {
        drop(guard);
        stream.write(&ClientResponse::NodeExecUpdate {
            status: ExecStatus::Disconnected,
            payload: None,
        })?;
        return Ok(());
    };

    let (resp_s, resp_r) = unbounded::<(ExecStatus, Option<ExecUpdatePayload>)>();
    sender.send((payload, resp_s))?;
    drop(guard);

    loop {
        match resp_r.recv_timeout(UNIX_KEEPALIVE_INTERVAL) {
            Ok((status, payload)) => {
                stream.write(&ClientResponse::NodeExecUpdate { status, payload })?;
                if status != ExecStatus::Pending {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                stream.write(&ClientResponse::NodeExecUpdate {
                    status: ExecStatus::Disconnected,
                    payload: None,
                })?;
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                stream.write(&ClientResponse::KeepAlive)?;
            }
        }
    }

    Ok(())
}

/// Main thread function for a single local client connection.
///
/// This is a blocking function and does not exit unless interrupted.
fn thread_main(mut stream: UnixStream, hub_state: HubStateMutex) -> Result<()> {
    loop {
        let command = stream.read::<ClientRequest>()?;
        println!("Received {command}");

        match command {
            ClientRequest::Subscribe => {
                let (s, r) = unbounded::<(u32, NodeUpdate)>();

                let mut guard = hub_state.lock().unwrap();
                let (_, _, ref mut subscribers) = *guard;
                subscribers.push(s);
                drop(guard);

                loop {
                    match r.recv_timeout(UNIX_KEEPALIVE_INTERVAL) {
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
            ClientRequest::ListNodes { query } => {
                let resp = list_nodes(query, &hub_state);
                stream.write(&resp)?;
            }
            ClientRequest::NodeExecute {
                node_serial,
                payload,
            } => {
                node_execute(&stream, (node_serial, payload), &hub_state)?;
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
