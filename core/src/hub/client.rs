use anyhow::{Result, anyhow, bail};
use chrono::DateTime;
use chrono::offset::Local;
use colored::Colorize;
use std::os::unix::net::UnixStream;
use std::time::{Duration, SystemTime};

use secmon::config::{CONFIG, get_config};
use secmon::logging::vprintln;
use secmon::models::hub::{ClientCommand, ClientResponse, Node};
use secmon::models::node::NodeDataError;
use secmon::models::packet::{Request, Response, ResultStatus};
use secmon::traits::iosered::IOSerialized;

macro_rules! match_strict {
    ( $response:expr, $pattern:pat, $return:expr ) => {
        match $response {
            $pattern => $return,
            ClientResponse::NodeNotFound => {
                eprintln!("Error: Node not found (likely pruned after disconnect grace period)");
                std::process::exit(1);
            }
            ClientResponse::Error(e) => {
                eprintln!("Error: {}", e);
                std::process::exit(1);
            }
            _ => {
                panic!("invalid hub daemon response: {}", $response);
            }
        }
    };
}

/// Prints info about a node in a human-friendly format.
fn print_node(node: &Node) {
    println!(
        "{}: {} ({})",
        "node".green().bold(),
        node.hostname.green(),
        match node.connected {
            true => "connected".green(),
            false => "disconnected".red(),
        }
    );
    println!("  {}: {}", "serial".bold(), node.serial);
    if let Some(ref group) = node.group {
        println!("  {}: {}", "group".bold(), group);
    };
    println!("  {}: {}", "address".bold(), node.address);
    let last_state_update_dt: DateTime<Local> = node.last_state_update.into();
    println!(
        "  {}: {}",
        "last state update".bold(),
        last_state_update_dt.format("%F %T")
    );

    macro_rules! print_err {
        ( $err:expr, $attr:expr ) => {
            match $err {
                NodeDataError::Initializing => {
                    println!("\n{}: Initializing", $attr.yellow().bold())
                }
                NodeDataError::NotMonitored => {
                    vprintln!("\n{}: NotMonitored", $attr.yellow().bold())
                }
                NodeDataError::Message(msg) => {
                    println!("\n{}: {msg}", $attr.yellow().bold())
                }
            }
        };
    }

    match &node.sessions {
        Ok(sessions) => {
            if !sessions.is_empty() {
                println!("{}:", "sessions".yellow().bold());
                let max_user_len = sessions
                    .iter()
                    .map(|session| session.user.len())
                    .max()
                    .unwrap_or(0);
                sessions.iter().for_each(|session| {
                    let dt: DateTime<Local> = session.login.into();
                    let from = match &session.from {
                        Some(from) => format!("({from})"),
                        None => "(/)".to_owned(),
                    };
                    println!(
                        "  {user: <user_width$}{login: <7}{from}",
                        user = session.user,
                        user_width = max_user_len + 2,
                        login = dt.format("%H:%M"),
                        from = from
                    );
                })
            }
        }
        Err(e) => print_err!(e, "sessions"),
    }

    match &node.wg_peers {
        Ok(wg_peers) => wg_peers.iter().for_each(|wg_peer| {
            println!("{}: {}", "wg peer".yellow().bold(), wg_peer.peer);
            println!("  {}: {}", "interface".bold(), wg_peer.interface);
            if let Some(endpoint) = &wg_peer.endpoint {
                println!("  {}: {}", "endpoint".bold(), endpoint);
            }
            if let Some(latest_handshake) = &wg_peer.latest_handshake {
                let dt: DateTime<Local> = (*latest_handshake).into();
                let parsed = format!("{}", dt.format("%F %T"));

                println!("  {}: {}", "latest handshake".bold(), parsed);
            }
        }),
        Err(e) => print_err!(e, "wg peers"),
    }
}

/// Executes command on a specific node and streams result.
fn exec_command(stream: &mut UnixStream, node: &Node, command: Request) -> Result<()> {
    let mut wait_timeout = get_config!(client).node_wait_timeout;
    let expire_time = match wait_timeout {
        0 => None,
        _ => Some(SystemTime::now() + Duration::from_secs(wait_timeout)),
    };

    println!(
        "{} ({})",
        node.address.to_string().bold().cyan(),
        node.hostname.bold().cyan()
    );
    stream.write(&ClientCommand::RawCommand {
        node_serial: node.serial,
        command,
        expire_time,
    })?;

    if wait_timeout != 0 {
        // set a read timeout if wait_timeout is enabled
        // hub would ignore command when command is expired
        // (add a little grace period here to ensure the relative read timeout
        //  is past the absolute command timeout sent to hub)
        stream.set_read_timeout(Some(
            Duration::from_secs(wait_timeout) + Duration::from_millis(100),
        ))?;
    }

    loop {
        let result = stream.read::<ClientResponse>();

        match result {
            Ok(resp) => {
                if wait_timeout != 0 {
                    // once first response is received, wait timeout no longer applies
                    stream.set_read_timeout(None)?;
                    wait_timeout = 0;
                }

                let raw_resp = match_strict!(resp, ClientResponse::RawResponse(raw_resp), raw_resp);
                // use centralized streaming response detection to ensure consistency
                let is_streaming = secmon::utils::is_streaming_response(&raw_resp);
                match raw_resp {
                    Response::ResultStream {
                        serial: _, // serial only applies to hub-node
                        status,
                        line,
                    } => match status {
                        ResultStatus::Pending => {
                            println!("{line}");
                        }
                        ResultStatus::Timeout => {
                            println!("{}: {}", "Done".bold(), "Timeout (Exec)".yellow().bold());
                        }
                        ResultStatus::Success => {
                            println!("{}: {}", "Done".bold(), "Success".green().bold());
                        }
                        ResultStatus::Failure => {
                            println!("{line}");
                            println!("{}: {}", "Done".bold(), "Failure".red().bold());
                        }
                    },
                    Response::Result {
                        serial: _, // serial only applies to hub-node
                        status: _,
                        output,
                    } => {
                        println!("{output}");
                        println!("{}: {}", "Done".bold(), "Generic Failure".red().bold());
                    }
                    Response::CommandExpired => {
                        println!("{}: {}", "Done".bold(), "Timeout (Wait)".red().bold());
                    }
                    Response::NodeDisconnected => {
                        println!("{}: {}", "Done".bold(), "Node disconnected".red().bold());
                    }
                    _ => {
                        // return immediately on invalid response
                        eprintln!("Invalid node response: {raw_resp}");
                        return Ok(());
                    }
                }
                if !is_streaming {
                    return Ok(());
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                println!("{}: {}", "Done".bold(), "Timeout (Wait)".yellow().bold());
                return Ok(());
            }
            Err(e) => Err(e)?,
        }
    }
}

/// Main function for command line client.
///
/// Note: This is a minimal viable implementation.
pub fn main(command: String, stream: &mut UnixStream) -> Result<()> {
    match command.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["subscribe"] => {
            stream.write(&ClientCommand::Subscribe)?;
            loop {
                let resp = stream.read::<ClientResponse>()?;
                println!("{}", resp);
            }
        }
        // note: label may be empty; that indicates listing nodes
        [query @ ("-" | _), label @ ..] => {
            if query == &"-" {
                stream.write(&ClientCommand::ListNodes)?;
            } else {
                stream.write(&ClientCommand::FindNodes {
                    query: (*query).to_owned(),
                })?;
            }

            let command = match label.is_empty() {
                true => None,
                false => Some(Request::Execute {
                    serial: 0, // remote shall replace this serial
                    command_label: label.join(" "),
                    stream: true,
                }),
            };

            let resp = stream.read::<ClientResponse>()?;
            let mut nodes = match_strict!(resp, ClientResponse::Nodes(nodes), nodes);
            if nodes.is_empty() {
                if query == &"-" {
                    bail!("No node is connected to hub");
                } else {
                    bail!("No node can be identified by {query:?}");
                }
            }
            secmon::utils::sort_nodes(&mut nodes, get_config!(client));
            for (i, node) in nodes.into_iter().filter(|node| node.connected).enumerate() {
                if i != 0 {
                    println!();
                }
                match command {
                    None => print_node(&node),
                    Some(ref command) => exec_command(stream, &node, command.clone())?,
                }
            }
        }
        _ => Err(anyhow!("Invalid command; Use 'secmon help' for help"))?,
    }

    Ok(())
}
