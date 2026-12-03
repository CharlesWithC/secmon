// Note: We observe hub behavior by connecting as client via unix socket.
// This implies an error may be caused by either `hub/remote.rs` or `hub/local.rs`,
// depending on whether it occurred on the hub-node link or the hub-client link.
//
// Note: Unique port and unix socket are used for each test to allow parallel testing.
//
// Note: We add quotation marks manually when dealing with keys, as keys are redacted in debug formatting.

#![allow(dead_code)] // make linters happy

use anyhow::{Result, anyhow};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::process::Command;
use std::time::Duration;
use tempfile::NamedTempFile;

use crate::utils::child::DaemonChild;
use crate::utils::socket::TempSocket;

pub mod child;
pub mod config;
pub mod socket;
pub mod wait;

pub const LAUNCH_TIMEOUT: Duration = Duration::from_millis(1000); // timeout for hub/node launch
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(3000); // timeout for node to connect/reconnect to hub
pub const DISCONNECT_TIMEOUT: Duration = Duration::from_millis(1000); // timeout for hub to detect that a node disconnected

pub enum Daemon {
    Hub,
    Node,
}

impl fmt::Debug for Daemon {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for Daemon {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Hub => "hub",
                Self::Node => "node",
            }
        )
    }
}

/// Helper function to spawn hub and node daemon and ensure both are up.
///
/// Returns tuple `(child_hub, child_node)`.
pub fn spawn_pair(
    config: &secmon::config::Config,
    unix_socket_path: &TempSocket,
) -> Result<(DaemonChild, DaemonChild)> {
    let mut child_hub = spawn_daemon(Daemon::Hub, config, unix_socket_path)?;
    child_hub.wait_for_hub_up()?;
    let mut child_node = spawn_daemon(Daemon::Node, config, unix_socket_path)?;
    child_node.wait_for_node_up()?;
    Ok((child_hub, child_node))
}

/// Writes config to tempfile and spawns hub or node.
///
/// Note: Config file is deleted at function return, since we do not need to preserve it.
pub fn spawn_daemon(
    daemon: Daemon,
    config: &secmon::config::Config,
    unix_socket_path: &TempSocket,
) -> Result<DaemonChild> {
    let config_str = toml::to_string(&config)?;
    let mut config_file = NamedTempFile::new()?;
    config_file.write_all(config_str.as_bytes())?;
    config_file.flush()?;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_secmon"));
    cmd.args([
        daemon.to_string().as_str(),
        "-c",
        config_file.path().to_str().unwrap(),
        "--unix-socket", // note: this is ignored by node daemon
        unix_socket_path.get_path().to_str().unwrap(),
    ]);
    let mut child = DaemonChild::spawn(&mut cmd)?;
    child.wait_for(
        "Using config",
        LAUNCH_TIMEOUT,
        anyhow!("{daemon} daemon did not load config within time limit"),
    )?;

    Ok(child)
}

/// Returns thread count from `/proc/{pid}/task`.
pub fn thread_count(pid: u32) -> io::Result<usize> {
    Ok(fs::read_dir(format!("/proc/{pid}/task"))?.count())
}

/// Returns open FD count from `/proc/{pid}/fd`.
pub fn open_fd_count(pid: u32) -> io::Result<usize> {
    Ok(fs::read_dir(format!("/proc/{pid}/fd"))?.count())
}
