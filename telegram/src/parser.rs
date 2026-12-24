use anyhow::Result;
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use tempfile::TempDir;

use secmon::models::hub::Node;
use secmon::models::node::{AuthLog, AuthLogDetail, NodeDataError, NodeEvent, NodeUpdate};
use secmon::models::packet::{Response, ResultStatus};

/// Returns node update parsed in user-friendly format.
///
/// `None` result means that the update is not worth notifying the user.
pub fn parse_node_update(node: &Node, data: &NodeUpdate) -> Option<String> {
    let mut result = format!("<b>{}</b> (<code>{}</code>)\n", node.hostname, node.address);
    let mut ok = false;

    macro_rules! get_pid {
        ( $process:expr ) => {
            $process
                .split_once('[')
                .and_then(|(_, r)| r.split_once(']'))
                .map_or_else(|| "unknown".to_owned(), |(l, _)| l.to_owned())
        };
    }

    if let Some(ref auth_log_res) = data.auth_log {
        ok = true;
        match auth_log_res {
            Ok(AuthLog {
                time: _,
                process,
                user,
                detail,
            }) => match detail {
                AuthLogDetail::SshConnect { host, port, method } => {
                    result += &format!(
                        "[SSH] <code>{user}</code> connected from <code>{host}:{port}</code> using {method}.\n"
                    )
                }
                AuthLogDetail::SshFailPassword { host, port } => {
                    result += &format!(
                        "[SSH] <b>FAILED</b> password login attempt for <code>{user}</code> from <code>{host}:{port}</code>.\n"
                    )
                }
                AuthLogDetail::SshDisconnect { host, port } => {
                    result += &format!(
                        "[SSH] <code>{user}</code> disconnected from <code>{host}:{port}</code>.\n"
                    )
                }
                AuthLogDetail::SuOpen { target_user } => {
                    result += &format!(
                        "[SU] <code>{user}</code> opened session for <code>{target_user}</code> (pid=<code>{}</code>).\n",
                        get_pid!(process)
                    )
                }
                AuthLogDetail::SuFail { target_user } => {
                    result += &format!(
                        "[SU] <code>{user}</code> FAILED to open session for <code>{target_user}</code> (pid=<code>{}</code>).\n",
                        get_pid!(process)
                    )
                }
                AuthLogDetail::SuClose { target_user } => {
                    result += &format!(
                        "[SU] A session for <code>{target_user}</code> was closed (pid=<code>{}</code>).\n",
                        get_pid!(process)
                    )
                }
            },
            Err(e) => result += &format!("[ERROR] {e}"),
        }
    }

    if let Some(ref event) = data.event {
        match event {
            NodeEvent::Connect { reconnect, .. } => {
                ok = true;
                if !reconnect {
                    result += "Node connected.\n";
                } else {
                    result += "Node reconnected.\n";
                }
            }
            NodeEvent::Disconnect => {
                ok = true;
                result += "Node disconnected.\n";
            }
            NodeEvent::KeepAlive => {} // do nothing if it's keepalive
        }
    }

    if ok { Some(result) } else { None }
}

/// Returns single node parsed in user-friendly format.
pub fn parse_node(tz: &Tz, node: &Node) -> String {
    let mut ret = String::new();

    let connected = match node.connected {
        true => "✅",
        false => "❌",
    };
    ret += match node.group {
        None => format!(
            "{connected} <b>{}</b> (<code>{}</code>)\n",
            node.hostname, node.address
        ),
        Some(ref group) => format!(
            "{connected} <b>{}</b> <code>{}</code> (<code>{}</code>)\n",
            node.hostname, group, node.address
        ),
    }
    .as_str();

    macro_rules! format_err {
        ( $err:expr, $attr:expr ) => {
            match $err {
                NodeDataError::Initializing => {
                    format!("{}: Initializing\n", $attr)
                }
                NodeDataError::NotMonitored => {
                    format!("")
                }
                NodeDataError::Message(msg) => {
                    format!("{}: {}\n", $attr, msg)
                }
            }
        };
    }

    match &node.sessions {
        Ok(sessions) => {
            if !sessions.is_empty() {
                ret += "sessions:\n";
                let max_user_len = sessions
                    .iter()
                    .map(|session| session.user.len())
                    .max()
                    .unwrap_or(0);
                sessions.iter().for_each(|session| {
                    let dt: DateTime<Utc> = session.login.into();
                    let dt: DateTime<Tz> = dt.with_timezone(tz);
                    let from = match &session.from {
                        Some(from) => format!("({from})"),
                        None => "(/)".to_owned(),
                    };
                    ret += format!(
                        "  <code>{user: <user_width$}</code><code>{login: <7}</code><code>{from}</code>\n",
                        user = session.user,
                        user_width = max_user_len + 2,
                        login = dt.format("%H:%M"),
                        from = from
                    )
                    .as_str();
                });
            }
        }
        Err(e) => ret += format_err!(e, "sessions").as_str(),
    }

    match &node.wg_peers {
        Ok(wg_peers) => {
            if !wg_peers.is_empty() {
                ret += "wg peers:\n";
                wg_peers.iter().for_each(|wg_peer| {
                    ret += format!("  <code>{}</code>", wg_peer.interface).as_str();
                    if let Some(endpoint) = &wg_peer.endpoint {
                        ret += format!("  <code>{}</code>", endpoint).as_str();
                    }
                    if let Some(latest_handshake) = &wg_peer.latest_handshake {
                        let dt: DateTime<Utc> = (*latest_handshake).into();
                        let dt: DateTime<Tz> = dt.with_timezone(tz);
                        let parsed = format!("{}", dt.format("%F %T"));

                        ret += format!("  <code>{}</code>", parsed).as_str();
                    }
                    ret += "\n";
                });
            }
        }
        Err(e) => ret += format_err!(e, "wg peers").as_str(),
    }

    ret
}

/// Returns node list parsed in user-friendly format.
///
/// `None` result means that there is no node in the list.
pub fn parse_node_list(tz: &Tz, nodes: &Vec<Node>) -> Option<String> {
    let mut ret = String::new();

    for node in nodes {
        ret += parse_node(tz, node).as_str();

        if !ret.is_empty() {
            ret += "\n";
        }
    }

    ret = ret.as_str().trim().to_owned();
    match ret.as_str() {
        "" => None,
        _ => Some(ret),
    }
}

/// Returns exec result in user-friendly format.
///
/// If output is too long (i.e. over 200 characters), it is stored in a temporary file.
/// `Some(tempdir)` and `Some(path)` are returned to access the file and clean up the directory.
pub fn parse_result(
    node: &Node,
    response: &Response,
) -> Result<(String, Option<TempDir>, Option<PathBuf>)> {
    match response {
        Response::Result {
            serial: _,
            status,
            output,
        } => {
            let mut ret = format!("<b>{}</b> (<code>{}</code>)\n", node.hostname, node.address);
            let mut tempdir: Option<TempDir> = None;
            let mut path: Option<PathBuf> = None;

            let output = match output.as_str().trim() {
                "" => "<i>No output</i>".to_owned(),
                text if text.len() <= 200 => format!("\n<code>{text}</code>"),
                text => {
                    // text.len() > 200
                    tempdir = Some(tempfile::tempdir()?);
                    path = Some(tempdir.as_ref().unwrap().path().join("output.txt"));
                    writeln!(File::create(path.as_ref().unwrap())?, "{text}")?;
                    "<i>See attached file</i>".to_owned()
                }
            };

            match status {
                ResultStatus::Timeout => {
                    ret += format!("⏰ Timeout: {}", output).as_str();
                }
                ResultStatus::Success => {
                    ret += format!("✅ Success: {}", output).as_str();
                }
                ResultStatus::Failure => {
                    ret += format!("❌ Failure: {}", output).as_str();
                }
                _ => {
                    ret += format!("⚠️ Unknown Status: {output}").as_str(); // shouldn't happen
                }
            }

            Ok((ret, tempdir, path))
        }
        Response::NodeDisconnected => {
            let mut ret = format!("<b>{}</b> (<code>{}</code>)\n", node.hostname, node.address);
            ret += "❌ Failure: Node disconnected";

            Ok((ret, None, None))
        }
        _ => Ok((
            format!("⚠️ Received unparsable result: {response}"),
            None,
            None,
        )),
    }
}
