// Note: We observe hub behavior by connecting as client via unix socket.
// This implies an error may be caused by either `hub/remote.rs` or `hub/local.rs`,
// depending on whether it occurred on the hub-node link or the hub-client link.
//
// Note: Unique port and unix socket are used for each test to allow parallel testing.
//
// Note: We add quotation marks manually when dealing with keys, as keys are redacted in debug formatting.

#![allow(dead_code)] // make linters happy

use anyhow::{Result, anyhow};
use secmon::models::hub as hub_models;
use secmon_utils::client as client_utils;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::{NamedTempFile, TempDir, tempdir};

use crate::utils::child::DaemonChild;

pub mod child;
pub mod config;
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

/// Writes config to tempfile and spawns hub or node.
///
/// Note: Config file is deleted at function return, since we do not need to preserve it.
pub fn spawn_daemon(
    daemon: Daemon,
    config: &secmon::config::Config,
    sock_path: &Path,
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
        sock_path.to_str().unwrap(),
    ]);
    let mut child = DaemonChild::spawn(&mut cmd)?;
    wait::wait_for(&mut child, "Using config", LAUNCH_TIMEOUT)
        .map_err(|_| anyhow!("{daemon} daemon did not load config within time limit"))?;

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

/// Creates a tempdir for secmon socket, and returns (tempdir, socket path).
///
/// TempDir is necessary because hub daemon creates a lock file for socket in same directory.
///
/// Side effect: Calls `set_secmon_sock` internally for convenience.
///
/// Note: Drop tempdir to clean up both socket and lock file.
pub fn make_sock_dir() -> Result<(TempDir, PathBuf)> {
    let dir = tempdir()?;
    let sock = dir.path().join("secmon.sock");
    Ok((dir, sock))
}

/// Helper function that wraps `utils::client`.
pub fn list_nodes(socket_path: &String) -> Result<Vec<hub_models::Node>> {
    client_utils::list_nodes_override(Some(socket_path))
        .map_err(|e| anyhow::anyhow!("list_nodes: {e}"))
}
