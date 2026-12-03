use anyhow::Result;
use secmon::models::hub as hub_models;
use secmon::models::packet as packet_models;
use secmon_utils::client as client_utils;
use std::path::PathBuf;
use tempfile::{TempDir, tempdir};

/// Struct that holds information for a socket in a temporary directory,
/// and implements functions from `secmon_utils::client` with socket path override.
///
/// Only path information is held and the socket is not automatically created.
/// The path shall be passed to hub daemon to bind to.
///
/// The temporary directory is deleted when the instance is dropped.
pub struct TempSocket {
    tempdir: TempDir,
    path: PathBuf,
}

impl TempSocket {
    /// Creates a temporary directory for socket.
    pub fn new() -> Result<Self> {
        let tempdir = tempdir()?;
        let path = tempdir.path().join("secmon.sock");
        Ok(Self { tempdir, path })
    }

    /// Get path to socket.
    pub fn get_path(&self) -> PathBuf {
        self.path.clone()
    }

    /// List all nodes connected to hub.
    pub fn list_nodes(&self) -> Result<Vec<hub_models::Node>> {
        client_utils::list_nodes_override(Some(&self.path.clone().into_string().unwrap()))
            .map_err(|e| anyhow::anyhow!("list_nodes: {e}"))
    }

    /// Executes command on a specific node with given serial and returns result.
    pub fn execute(
        &self,
        serial: u32,
        command_label: String,
        expires_in: u64,
        stream: bool,
    ) -> Result<packet_models::Response> {
        match stream {
            false => client_utils::raw_command_override(
                Some(&self.path.clone().into_string().unwrap()),
                serial,
                packet_models::Request::Execute {
                    serial: 0,
                    command_label,
                    stream,
                },
                expires_in,
            )
            .map_err(|e| anyhow::anyhow!("raw_command: {e}")),
            true => panic!("streamed response is not yet supported"),
        }
    }
}
