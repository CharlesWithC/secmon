use anyhow::{Result, anyhow};
use crossbeam_channel::{Receiver, unbounded};
use secmon::models::node::NodeUpdate;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::SystemTime;

use secmon::models::hub::{ClientCommand, ClientResponse, Node, UNIX_KEEPALIVE_INTERVAL};
use secmon::models::packet::{Request, Response};
use secmon::traits::iosered::IOSerialized;
use secmon::utils::{get_socket_path, is_streaming_response};

#[doc(hidden)]
#[macro_export]
macro_rules! __match_response {
    ( $action:expr, $response:expr, $pattern:pat, $return:expr ) => {
        match $response {
            $pattern => Ok($return),
            secmon::models::hub::ClientResponse::NodeNotFound => Err(anyhow::anyhow!(
                "Unable to {}: Node not found (likely pruned after disconnect grace period)",
                $action
            )),
            secmon::models::hub::ClientResponse::Error(e) => {
                Err(anyhow::anyhow!("Unable to {}: {}", $action, e))
            }
            _ => Err(anyhow::anyhow!(
                "Unable to {}: Invalid hub daemon response: {}",
                $action,
                $response
            )),
        }
    };
}
pub use __match_response as match_response;

/// Client socket to hub daemon, with built-in mutex to avoid data races.
///
/// First mutex holds socket stream. Second mutex holds flag (default `false`) on
/// whether to wait for socket mutex lock on drop, i.e. wait until socket is closed on drop.
pub struct ClientSocket(Arc<Mutex<UnixStream>>, Arc<Mutex<bool>>);

impl ClientSocket {
    /// Creates a new socket connection to hub daemon with default socket path.
    pub fn new() -> Result<Self> {
        let stream = UnixStream::connect(get_socket_path())?;
        Ok(ClientSocket(
            Arc::new(Mutex::new(stream)),
            Arc::new(Mutex::new(false)),
        ))
    }

    /// Creates a new socket connection to hub daemon with custom socket path.
    pub fn from_path(socket_path: String) -> Result<Self> {
        let stream = UnixStream::connect(socket_path)?;
        Ok(ClientSocket(
            Arc::new(Mutex::new(stream)),
            Arc::new(Mutex::new(false)),
        ))
    }

    /// Get flag value for whether to wait for mutex lock on drop.
    pub fn get_drop_wait(&self) -> bool {
        *self.1.lock().unwrap()
    }

    /// Set flag value for whether to wait for mutex lock on drop.
    pub fn set_drop_wait(&self, flag: bool) {
        *self.1.lock().unwrap() = flag;
    }

    /// Sends `command` to hub in thread w/o blocking. Response streaming is supported.
    ///
    /// Returns `Receiver<ClientResponse>` that yields response until request is completed.
    ///
    /// If an error occurs while reading from socket stream, then response stops early without warning.
    /// Thus, response consumer should check validity and completeness of the response.
    ///
    /// Note: When calling this method directly, `KeepAlive` responses shall be ignored.
    ///
    /// Note: If `Receiver` is dropped when there is a streamed response (`NodeUpdate` or `RawResponse`),
    /// then socket is closed after next response from hub (may be `KeepAlive`).
    ///
    /// Note: This locks internal mutex on socket, so no requests can be processed simultaneously.
    pub fn request(&self, command: ClientCommand) -> Result<Receiver<ClientResponse>> {
        let (tx, rx) = unbounded::<ClientResponse>();

        let mutex = self.0.clone();
        thread::spawn(move || -> Result<()> {
            let mut stream = mutex.lock().unwrap();

            stream.set_write_timeout(Some(UNIX_KEEPALIVE_INTERVAL * 3))?;
            stream.set_read_timeout(Some(UNIX_KEEPALIVE_INTERVAL * 3))?;

            stream.write(&command)?;

            loop {
                let resp = stream.read::<ClientResponse>()?;

                let is_node_update = matches!(resp, ClientResponse::NodeUpdate { .. });
                let is_keep_alive = matches!(resp, ClientResponse::KeepAlive);
                let is_streaming = match resp {
                    ClientResponse::RawResponse(ref resp) => is_streaming_response(resp),
                    ClientResponse::NodeUpdate { .. } => true,
                    _ => false,
                };

                // ignore channel error so we don't release socket mid-execution
                // unless it's for subscription (where client unsubscribes by closing connection)
                let r = tx.send(resp);
                if is_node_update && let Err(e) = r {
                    return Err(anyhow!(e));
                }

                if !is_streaming && !is_keep_alive {
                    return Ok(());
                };
            }
        });

        Ok(rx)
    }

    /// Sends `command` to hub. Waits and returns the first response packet.
    ///
    /// Note: If `command` triggers response streaming, then all response packets except
    /// the first one will be discarded. The socket will be locked until the request
    /// is completed to avoid data corruption.
    pub fn request_blocking(&self, command: ClientCommand) -> Result<ClientResponse> {
        let rx = self.request(command)?;
        Ok(rx.recv()?)
    }

    /// Subscribes to `NodeUpdate`.
    ///
    /// Returns `Receiver<(serial: u32, NodeUpdate)>`.
    pub fn subscribe(&self) -> Result<Receiver<(u32, NodeUpdate)>> {
        let raw_rx = self.request(ClientCommand::Subscribe)?;

        // thread to unpack `ClientResponse::NodeUpdate`
        let (tx, rx) = unbounded::<(u32, NodeUpdate)>();
        thread::spawn(move || -> Result<()> {
            loop {
                let raw_resp = raw_rx.recv()?;
                match raw_resp {
                    ClientResponse::KeepAlive => {}
                    ClientResponse::NodeUpdate { node_serial, data } => {
                        let _ = tx.send((node_serial, data));
                    }
                    _ => {
                        eprintln!("Invalid node response: {raw_resp:?}");
                    }
                }
            }
        });

        Ok(rx)
    }

    /// Returns all nodes connected to hub.
    pub fn list_nodes(&self) -> Result<Vec<Node>> {
        let resp = self.request_blocking(ClientCommand::ListNodes)?;
        let nodes = match_response!("list nodes", resp, ClientResponse::Nodes(nodes), nodes)?;
        Ok(nodes)
    }

    /// Returns list of nodes identified by `query`.
    pub fn find_nodes(&self, query: String) -> Result<Vec<Node>> {
        let resp = self.request_blocking(ClientCommand::FindNodes { query })?;
        let nodes = match_response!("find nodes", resp, ClientResponse::Nodes(nodes), nodes)?;
        Ok(nodes)
    }

    /// Executes `command_label` on node identified by `serial` with response streaming.
    ///
    /// Returns `Receiver<Response>` that yields response until request is completed.
    pub fn execute(
        &self,
        serial: u32,
        command_label: String,
        expire_time: Option<SystemTime>,
    ) -> Result<Receiver<Response>> {
        let raw_rx = self.request(ClientCommand::RawCommand {
            node_serial: serial,
            command: Request::Execute {
                serial,
                command_label,
                stream: true,
            },
            expire_time,
        })?;

        // thread to unpack `ClientResponse::RawResponse`
        let (tx, rx) = unbounded::<Response>();
        thread::spawn(move || -> Result<()> {
            loop {
                let raw_resp = raw_rx.recv()?;
                match raw_resp {
                    ClientResponse::KeepAlive => {}
                    ClientResponse::RawResponse(resp) => {
                        let _ = tx.send(resp);
                    }
                    _ => {
                        eprintln!("Invalid node response: {raw_resp:?}");
                    }
                }
            }
        });

        Ok(rx)
    }

    /// Executes `command` on node identified by `serial` without response streaming.
    ///
    /// Returns `Response` that contains the complete response.
    pub fn execute_blocking(
        &self,
        serial: u32,
        command_label: String,
        expire_time: Option<SystemTime>,
    ) -> Result<Response> {
        let rx = self.request(ClientCommand::RawCommand {
            node_serial: serial,
            command: Request::Execute {
                serial,
                command_label,
                stream: false,
            },
            expire_time,
        })?;

        loop {
            let resp = rx.recv()?;

            if matches!(resp, ClientResponse::KeepAlive) {
                continue;
            }

            let response = match_response!(
                "execute",
                resp,
                ClientResponse::RawResponse(response),
                response
            )?;

            return Ok(response);
        }
    }
}

impl Drop for ClientSocket {
    fn drop(&mut self) {
        if self.get_drop_wait() {
            let stream = self.0.lock().unwrap();
            drop(stream);
        }
    }
}
