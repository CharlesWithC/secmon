// Note: We observe hub behavior by connecting as client via unix socket.
// This implies an error may be caused by either `hub/remote.rs` or `hub/local.rs`,
// depending on whether it occurred on the hub-node link or the hub-client link.
//
// Note: Unique port and unix socket are used for each test to allow parallel testing.
//
// Note: We add quotation marks manually when dealing with keys, as keys are redacted in debug formatting.

#![allow(dead_code)] // make linters happy

use anyhow::{Result, anyhow};
use std::collections::HashMap;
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
pub const NODE_UPDATE_TIMEOUT: Duration = Duration::from_millis(1000); // tiimeout for node to send an update to hub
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
    socket: &TempSocket,
    env: Option<HashMap<String, String>>,
) -> Result<(DaemonChild, DaemonChild)> {
    let mut child_hub = spawn_daemon(Daemon::Hub, config, socket, env.clone())?;
    child_hub.wait_for_hub_up()?;
    let mut child_node = spawn_daemon(Daemon::Node, config, socket, env.clone())?;
    child_node.wait_for_node_up()?;
    Ok((child_hub, child_node))
}

/// Writes config to tempfile and spawns hub or node.
///
/// Note: Config file is deleted at function return, since we do not need to preserve it.
pub fn spawn_daemon(
    daemon: Daemon,
    config: &secmon::config::Config,
    socket: &TempSocket,
    env: Option<HashMap<String, String>>,
) -> Result<DaemonChild> {
    let config_str = toml::to_string(&config)?;
    let mut config_file = NamedTempFile::new()?;
    config_file.write_all(config_str.as_bytes())?;
    config_file.flush()?;

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_secmon"));
    cmd.envs(env.unwrap_or_default());
    cmd.args([
        daemon.to_string().as_str(),
        "-c",
        config_file.path().to_str().unwrap(),
        "--unix-socket", // note: this is ignored by node daemon
        socket.get_path().to_str().unwrap(),
        "-v",
    ]);
    let mut child = DaemonChild::spawn(&mut cmd)?;
    child.wait_for(
        "Using config",
        LAUNCH_TIMEOUT,
        anyhow!("{daemon} daemon did not load config within time limit"),
    )?;

    Ok(child)
}

/// Thread and open file descriptor count from a process.
#[derive(Copy, Clone, PartialEq, Eq, Default)]
pub struct Proc {
    /// Thread count from `/proc/{pid}/task`.
    pub tc: usize,
    /// Open file descriptor count from `/proc/{pid}/fd`.
    pub fdc: usize,
}

/// Returns `Proc` for process `pid`.
pub fn get_proc(pid: u32) -> io::Result<Proc> {
    let tc = fs::read_dir(format!("/proc/{pid}/task"))?.count();
    let fdc = fs::read_dir(format!("/proc/{pid}/fd"))?.count();
    Ok(Proc { tc, fdc })
}

/// Helper function to wait until `get_proc(pid)` is same as `proc_s`, or timeout after 1000ms.
///
/// If not the same, then assertion will fail.
pub fn assert_proc(pid: u32, proc_s: Proc) -> Result<()> {
    let (ok, wait_time, proc) = wait::wait_cond(
        get_proc(pid)?,
        |proc| *proc == proc_s,
        |proc| {
            *proc = get_proc(pid)?;
            Ok(())
        },
        Duration::from_millis(1000),
        Duration::from_millis(10),
    )?;

    println!("tc = {}, fdc = {}", proc.tc, proc.fdc);
    println!(
        "Thread count and open file descriptor count lookup completed in {}ms",
        wait_time.as_millis()
    );
    assert!(
        ok,
        "Number of threads (tc) and open file descriptors (fdc) should be same as at start time (tc = {} -> {}, fdc = {} -> {})",
        proc_s.tc, proc.tc, proc_s.fdc, proc.fdc
    );

    Ok(())
}
