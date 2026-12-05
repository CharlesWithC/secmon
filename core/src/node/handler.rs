use anyhow::{Result, anyhow};
use crossbeam_channel::Sender;
use std::io::{BufRead, BufReader, Read};
use std::process;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use secmon::config::{CONFIG, NodeResource, get_config};
use secmon::models::node::{NodeDataError, NodeStateMutex, NodeUpdate};
use secmon::models::packet::{Request, Response, ResultStatus};
use secmon::traits::exec::{ChildWait, CommandExec, ExecResult};

/// Handles raw command execution.
fn handle_exec_command(
    sw_s: &Sender<Response>,
    serial: u32,
    command: process::Command,
    stream: bool,
) -> Result<()> {
    let node_config = get_config!(node);

    let timeout = match node_config.command_execute_timeout {
        0 => None,
        sec => Some(Duration::from_secs(sec)),
    };

    if !stream {
        // `command.run` nicely abstracts child process and timeout handling
        let result = command.run(timeout);
        sw_s.send(match result {
            Ok(output) => match output {
                ExecResult {
                    timeout_kill: true,
                    status: _,
                    output,
                } => Response::Result {
                    serial,
                    status: ResultStatus::Timeout,
                    output,
                },
                ExecResult {
                    timeout_kill: false,
                    status,
                    output,
                } if status.success() => Response::Result {
                    serial,
                    status: ResultStatus::Success,
                    output,
                },
                ExecResult {
                    timeout_kill: false,
                    status: _,
                    output,
                } => Response::Result {
                    serial,
                    status: ResultStatus::Failure,
                    output,
                },
            },
            Err(error) => Response::Result {
                serial,
                status: ResultStatus::Failure,
                output: error,
            },
        })?;
    } else {
        macro_rules! stream_failure {
            ( $sw_s:expr, $err:expr ) => {{
                sw_s.send(Response::ResultStream {
                    serial,
                    status: ResultStatus::Pending,
                    line: $err,
                })?;
                sw_s.send(Response::ResultStream {
                    serial,
                    status: ResultStatus::Failure,
                    line: String::from(""),
                })?;
            }};
        }

        match command.stream() {
            Ok((mut child, reader)) => {
                // we handle child process and reader in the raw way for streaming
                // thread is used to read output so we can wait for child (possibly with timeout)
                // the architecture is highly similar to `command.run`
                let t_sw_s = sw_s.clone();
                let t = thread::spawn(move || -> Result<()> {
                    let buf_reader = BufReader::new(reader);

                    for line in buf_reader.lines().map_while(Result::ok) {
                        t_sw_s.send(Response::ResultStream {
                            serial,
                            status: ResultStatus::Pending,
                            line,
                        })?;
                    }

                    Ok(())
                });

                let result = child.wait_timeout(timeout);

                // note: it is possible that stream breaks before child exits, such as
                //       when the connection is broken; we still wait for child to finish

                t.join().unwrap()?; // wait for thread to complete

                match result {
                    Ok(result) => match result.timeout_kill {
                        true => sw_s.send(Response::ResultStream {
                            serial,
                            status: ResultStatus::Timeout,
                            line: String::from(""),
                        })?,
                        false => sw_s.send(Response::ResultStream {
                            serial,
                            status: match result.status.success() {
                                true => ResultStatus::Success,
                                false => ResultStatus::Failure,
                            },
                            line: format!("{result}"),
                        })?,
                    },
                    Err(e) => {
                        stream_failure!(sw_s, format!("{e}"));
                    }
                }
            }
            Err(e) => stream_failure!(sw_s, e.to_string()),
        }
    }
    Ok(())
}

/// Handles command from hub.
pub fn handle_command(
    sw_s: &Sender<Response>,
    command: &Request,
    node_state_mutex: &NodeStateMutex,
) -> Result<()> {
    match command {
        Request::NodeState => {
            let node_state = node_state_mutex.lock().unwrap().clone();
            let sw_s = sw_s.clone();
            thread::spawn(move || -> Result<()> {
                #[cfg(feature = "fault-injection")]
                crate::fault::get_fault_config!(node_state_delay)
                    .inspect(|delay| thread::sleep(Duration::from_secs(*delay)));

                sw_s.send(Response::NodeState(node_state))?;
                Ok(())
            });
        }
        &Request::Execute {
            serial,
            ref command_label,
            stream,
        } => {
            let node_config = get_config!(node);
            match node_config.command_allowlist.get(command_label) {
                Some(command) => match shlex::split(command.as_str()) {
                    Some(parts) => {
                        let mut command = process::Command::new(parts[0].as_str());
                        command.args(parts[1..].to_vec());

                        let sw_s = sw_s.clone();
                        thread::spawn(move || handle_exec_command(&sw_s, serial, command, stream));
                        // we use channel to mux results into tcp stream, and serial to identify result
                    }
                    None => {
                        sw_s.send(Response::Result {
                            serial,
                            status: ResultStatus::Failure,
                            output: format!("Failed to parse command for {command_label:?}"),
                        })?;
                    }
                },
                None => {
                    sw_s.send(Response::Result {
                        serial,
                        status: ResultStatus::Failure,
                        output: format!("{command_label:?} is not an allowed command"),
                    })?;
                }
            }
        }
    };

    Ok(())
}

/// Fetches and updates stored `node_state` in place.
///
/// Returns whether some update is made, and atomic update of new state.
pub fn update_node_state(node_state_mutex: &NodeStateMutex) -> (bool, NodeUpdate) {
    let node_config = get_config!(node);

    /// Function to map resource label to node state label.
    fn map_resource(resource: &NodeResource) -> &str {
        match resource {
            NodeResource::Who => "sessions",
            NodeResource::Wg => "wg_peers",
            _ => "",
        }
    }

    /// Macro to fetch updates based on `node_config`.
    macro_rules! fetch_updates {
        ( $( $attr:ident ),* ) => { paste::paste! {
            $(let $attr = if node_config.resources.iter().any(|s| map_resource(s) == stringify!($attr)) {
                let result = crate::node::data::[<get_ $attr>]();
                match result {
                    // repack the result to use NodeStateError
                    Ok(result) => Ok(result),
                    Err(e) => Err(NodeDataError::Message(e)),
                }
            } else {
                Err(NodeDataError::NotMonitored)
            };)*
        }}
    }
    fetch_updates!(sessions, wg_peers);

    /// Macro to compare and update node state.
    ///
    /// Returns a tuple of whether some update is made, and atomic update of new state.
    macro_rules! cmp_upd_state {
        ( $node_state:expr, [$( $attr:ident ),*] ) => {{
            let mut data = NodeUpdate {
                $($attr: None,)*
                auth_log: None, // not monitored here
                event: None, // hub-exclusive attribute
            };
            let mut updated = false;
            $(if $attr != $node_state.$attr {
                $node_state.$attr = $attr.clone();
                data.$attr = Some($attr);
                updated = true;
            })*
            (updated, data)
        }}
    }

    let mut node_state = node_state_mutex.lock().unwrap();
    cmp_upd_state!(node_state, [sessions, wg_peers])
}

/// Macro to try to wait for a child to exit, and ignore error if fails.
macro_rules! wait_child {
    ( $child_opt_mutex:expr ) => {
        let child_opt = &mut *$child_opt_mutex.lock().unwrap();
        match child_opt {
            Some(child) => {
                let _ = child.wait();
            }
            None => {}
        }
        *child_opt = None;
    };
}

/// Runs `journalctl` as a child process and sends parsed updates through `sw_s`.
///
/// The child process is moved into `child_opt_mutex` once spawned.
///
/// This is a blocking function and does not exit until child process is killed.
fn run_journalctl(
    sw_s: &Sender<Response>,
    child_opt_mutex: &Arc<Mutex<Option<process::Child>>>,
) -> Result<()> {
    let node_config = get_config!(node);

    let mut args = vec![
        "-f", // block and print updates
        "-n",
        "0",  // ignore past log
        "-o", // set timestamp format
        "short-iso",
        "-q", // stay quiet on warning message
    ]; // base args
    if node_config
        .resources
        .iter()
        .any(|s| matches!(s, NodeResource::Auth))
    {
        args.extend([
            "-t",
            "sshd", // old sshd identifier
            "-t",
            "sshd-session", // modern sshd identifier
            "-t",
            "su", // su sessions
            "-t",
            "login", // tty login
        ]);
    }

    let mut child = process::Command::new("journalctl")
        .args(args)
        .stdout(process::Stdio::piped())
        .stderr(process::Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("Failed to spawn journalctl child process: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or(anyhow!("Failed to capture journalctl stdout"))?;

    let stderr = child
        .stderr
        .take()
        .ok_or(anyhow!("Failed to capture journalctl stderr"))?;

    let mut guard = child_opt_mutex.lock().unwrap();
    *guard = Some(child);
    drop(guard);

    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(Result::ok) {
        // blocking loop
        // return early only if channel for sending `NodeUpdate` is closed
        match crate::node::data::parse_journalctl_log(line) {
            Ok(Some(log)) => {
                let result = sw_s.send(Response::NodeUpdate(NodeUpdate {
                    sessions: None,
                    wg_peers: None,
                    auth_log: Some(Ok(log)),
                    event: None,
                }));
                if result.is_err() {
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(e) => {
                let result = sw_s.send(Response::NodeUpdate(NodeUpdate {
                    sessions: None,
                    wg_peers: None,
                    auth_log: Some(Err(NodeDataError::Message(format!(
                        "Error parsing journalctl output: {e}"
                    )))),
                    event: None,
                }));
                if result.is_err() {
                    return Ok(());
                }
            }
        }
    }

    wait_child!(child_opt_mutex);

    let mut reader = BufReader::new(stderr);
    let mut buf = String::new();
    reader
        .read_to_string(&mut buf)
        .map_err(|e| anyhow!("Unable to process journalctl stderr: {e}"))?;
    if !buf.trim().is_empty() {
        let _ = sw_s.send(Response::NodeUpdate(NodeUpdate {
            sessions: None,
            wg_peers: None,
            auth_log: Some(Err(NodeDataError::Message(format!(
                "Error executing journalctl: {buf}"
            )))),
            event: None,
        }));
    }

    Ok(())
}

/// Handles journalctl log collection and error relaying.
///
/// Returns `true` if no error is raised, otherwise `false`.
///
/// This is a blocking function and does not exit until child process is killed.
pub fn handle_journalctl(
    sw_s: &Sender<Response>,
    child_opt_mutex: &Arc<Mutex<Option<process::Child>>>,
) -> bool {
    match run_journalctl(sw_s, child_opt_mutex) {
        Ok(_) => true,
        Err(e) => {
            let _ = sw_s.send(Response::NodeUpdate(NodeUpdate {
                sessions: None,
                wg_peers: None,
                auth_log: Some(Err(NodeDataError::Message(format!(
                    "Error processing journalctl data: {e:?}"
                )))),
                event: None,
            }));
            false
        }
    }
}
