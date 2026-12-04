use anyhow::Result;
use crossbeam_channel::Receiver;
use delegate::delegate;
use secmon::models::hub as hub_models;
use secmon::models::packet as packet_models;
use secmon_utils::client as client_utils;
use std::path::PathBuf;
use std::time::SystemTime;
use tempfile::{TempDir, tempdir};

/// Temporary client socket in a temporary directory.
///
/// Socket connection is created at request time and dropped once done, i.e.
/// there is no proactive or lasting connection, since hub daemon may not be
/// ready and may restart.
///
/// Requests are delegated to `secmon::utils::client::ClientSocket`.
///
/// The temporary directory is deleted when the instance is dropped.
pub struct TempSocket {
    tempdir: TempDir,
    path: PathBuf,
}

impl TempSocket {
    delegate! {
        to client_utils::ClientSocket::from_path(self.path.clone().into_string().unwrap())? {
            pub fn request(&self, command: hub_models::ClientCommand) -> Result<Receiver<hub_models::ClientResponse>>;
            pub fn request_blocking(&self, command: hub_models::ClientCommand) -> Result<hub_models::ClientResponse>;
            pub fn list_nodes(&self) -> Result<Vec<hub_models::Node>>;
            pub fn find_nodes(&self, query: String) -> Result<Vec<hub_models::Node>>;
            pub fn execute(&self, serial: u32, command_label: String, expire_time: Option<SystemTime>) -> Result<Receiver<packet_models::Response>>;
            pub fn execute_blocking(&self, serial: u32, command_label: String, expire_time: Option<SystemTime>) -> Result<packet_models::Response>;
        }
    }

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
}
