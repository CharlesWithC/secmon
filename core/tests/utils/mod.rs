// Note: We observe hub behavior by connecting as client via unix socket.
// This implies an error may be caused by either `hub/remote.rs` or `hub/local.rs`,
// depending on whether it occurred on the hub-node link or the hub-client link.
//
// Note: Unique port and unix socket are used for each test to allow parallel testing.
//
// Note: We add quotation marks manually when dealing with keys, as keys are redacted in debug formatting.

#![allow(dead_code)] // make linters happy

use anyhow::{Result, anyhow};
use secmon::models::packet as packet_models;
use std::collections::HashMap;
use std::fmt;
use std::io::Write;
use std::process::Command;
use std::time::Duration;
use tempfile::NamedTempFile;

use crate::utils::child::DaemonChild;
use crate::utils::socket::TempSocket;

pub mod child;
pub mod config;
pub mod proc;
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

/// Helper function to spawn hub with no guarantee whether it is up.
pub fn spawn_hub(
    config: secmon::config::HubConfig,
    socket: &TempSocket,
    env: Option<HashMap<String, String>>,
) -> Result<DaemonChild> {
    spawn_daemon(
        Daemon::Hub,
        &secmon::config::Config {
            hub: config,
            ..Default::default()
        },
        socket,
        env,
    )
}

/// Helper function to spawn node with no guarantee whether it is up.
pub fn spawn_node(
    config: secmon::config::NodeConfig,
    socket: &TempSocket,
    env: Option<HashMap<String, String>>,
) -> Result<DaemonChild> {
    spawn_daemon(
        Daemon::Node,
        &secmon::config::Config {
            node: config,
            ..Default::default()
        },
        socket,
        env,
    )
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

/// Helper function to check if `response` is a pending `packet_models::Response::ResultStream`.
pub fn assert_pending_result_stream(resp: packet_models::Response) {
    if let packet_models::Response::ResultStream { status, .. } = resp {
        assert!(
            status == packet_models::ResultStatus::Pending,
            "should receive pending response from node, got: {resp:?}",
        );
    } else {
        panic!("expected Response::ResultStream, got {resp:?}");
    }
}
