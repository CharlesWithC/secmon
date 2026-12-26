use anyhow::{Result, anyhow, bail};
use chrono::DateTime;
use chrono::offset::Local;
use colored::Colorize;
use std::os::unix::net::UnixStream;

use secmon::config::{CONFIG, get_config};
use secmon::logging::vprintln;
use secmon::models::hub::{ClientRequest, ClientResponse, ClientResponseError, Node};
use secmon::models::node::NodeDataError;
use secmon::models::packet::{ExecPayload, ExecStatus, ExecUpdatePayload};
use secmon::traits::iosered::IOSerialized;

macro_rules! match_extract {
    ( $response:expr, $pattern:pat, $return:expr ) => {
        match $response {
            $pattern => $return,
            ClientResponse::Error(err) => match err {
                ClientResponseError::NodeNotFound => bail!("Error: Node not found"),
                ClientResponseError::Generic(err) => bail!("Error: {err}"),
            },
            _ => {
                bail!("Invalid hub daemon response: {}", $response);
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
    let last_state_update_dt: DateTime<Local> = node.last_update.into();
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
                NodeDataError::Generic(err) => {
                    println!("\n{}: {err}", $attr.yellow().bold())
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
fn exec_command(stream: &mut UnixStream, node: &Node, payload: ExecPayload) -> Result<()> {
    println!(
        "{} ({})",
        node.address.to_string().bold().cyan(),
        node.hostname.bold().cyan()
    );
    stream.write(&ClientRequest::NodeExecute {
        node_serial: node.serial,
        payload,
    })?;

    loop {
        let resp = stream.read::<ClientResponse>()?;

        if matches!(resp, ClientResponse::KeepAlive) {
            continue;
        }

        let (status, payload) = match_extract!(
            resp,
            ClientResponse::NodeExecUpdate { status, payload },
            (status, payload)
        );

        if let Some(output) = payload {
            match output {
                ExecUpdatePayload::Line(..) => println!("{output}"),
                _ => println!("{}", format!("{output}").yellow().bold()),
            }
        }

        match status {
            ExecStatus::Pending => {}
            ExecStatus::Timeout => {
                println!("{}: {}", "Done".bold(), "Timeout (Exec)".yellow().bold());
            }
            ExecStatus::Success => {
                println!("{}: {}", "Done".bold(), "Success".green().bold());
            }
            ExecStatus::Failure => {
                println!("{}: {}", "Done".bold(), "Failure".red().bold());
            }
            ExecStatus::Disconnected => {
                println!("{}: {}", "Done".bold(), "Node disconnected".red().bold());
            }
        };

        if status != ExecStatus::Pending {
            return Ok(());
        }
    }
}

/// Main function for command line client.
///
/// Note: This is a minimal viable implementation.
pub fn main(command: String, stream: &mut UnixStream) -> Result<()> {
    match command.split_whitespace().collect::<Vec<_>>().as_slice() {
        ["subscribe"] => {
            stream.write(&ClientRequest::Subscribe)?;
            loop {
                let resp = stream.read::<ClientResponse>()?;

                if matches!(resp, ClientResponse::KeepAlive) {
                    continue;
                }

                println!("{}", resp);
            }
        }
        // note: label may be empty; that indicates listing nodes
        [query @ ("-" | _), label @ ..] => {
            if query == &"-" {
                stream.write(&ClientRequest::ListNodes { query: None })?;
            } else {
                stream.write(&ClientRequest::ListNodes {
                    query: Some((*query).to_owned()),
                })?;
            }

            let payload = match label.is_empty() {
                true => None,
                false => Some(ExecPayload::Label(label.join(" "))),
            };

            let resp = stream.read::<ClientResponse>()?;
            let mut nodes = match_extract!(resp, ClientResponse::Nodes(nodes), nodes);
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
                match payload {
                    None => print_node(&node),
                    Some(ref command) => exec_command(stream, &node, command.clone())?,
                }
            }
        }
        _ => Err(anyhow!("Invalid command; Use 'secmon help' for help"))?,
    }

    Ok(())
}
