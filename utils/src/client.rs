use anyhow::{Result, anyhow, bail};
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
pub struct ClientSocket {
    /// Socket stream. This can be cloned for background requests.
    stream: Option<UnixStream>,
    /// Whether stream is locked for read/write.
    lock: Arc<Mutex<bool>>,
    /// Whether socket is pending shutdown (after `.close()` is called).
    shutdown: Arc<Mutex<bool>>,
}

impl ClientSocket {
    /// Creates a new socket connection to hub daemon with default socket path.
    pub fn new() -> Result<Self> {
        Self::from_path(get_socket_path())
    }

    /// Creates a new socket connection to hub daemon with custom socket path.
    pub fn from_path(socket_path: String) -> Result<Self> {
        let stream = UnixStream::connect(socket_path)?;
        stream.set_write_timeout(Some(UNIX_KEEPALIVE_INTERVAL * 3))?;
        stream.set_read_timeout(Some(UNIX_KEEPALIVE_INTERVAL * 3))?;
        Ok(ClientSocket {
            stream: Some(stream),
            lock: Arc::new(Mutex::new(false)),
            shutdown: Arc::new(Mutex::new(false)),
        })
    }

    /// Mark socket as closed, blocking new requests.
    ///
    /// Existing request (if any) closes within `UNIX_KEEPALIVE_TIMEOUT`.
    ///
    /// Call `.wait()` to wait for shutdown to complete.
    pub fn shutdown(&mut self) {
        *self.shutdown.lock().unwrap() = true;
        self.stream = None; // drop root stream
    }

    /// Wait for last request to complete.
    pub fn wait(&self) {
        drop(self.lock.lock().unwrap());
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

        if *self.shutdown.lock().unwrap() {
            bail!("Request rejected: Socket pending shutdown");
        }

        *self.lock.lock().unwrap() = true;

        let lock_t = self.lock.clone();
        let shutdown_t = self.shutdown.clone();
        let mut stream = self
            .stream
            .as_ref()
            .ok_or_else(|| anyhow!("Request rejected: Socket is closed"))?
            .try_clone()?;
        thread::spawn(move || -> Result<()> {
            stream.write(&command)?;

            let unlock = || *lock_t.lock().unwrap() = false;

            loop {
                // note: we will receive a message at least every UNIX_KEEPALIVE_INTERVAL
                let resp = stream.read::<ClientResponse>().inspect_err(|_| unlock())?;

                if *shutdown_t.lock().unwrap() {
                    unlock();
                    bail!("Request aborted: Socket pending shutdown");
                }

                let is_streaming = match resp {
                    ClientResponse::RawResponse(ref resp) => is_streaming_response(resp),
                    ClientResponse::NodeUpdate { .. } => true,
                    ClientResponse::KeepAlive => true,
                    _ => false,
                };

                // ignore channel error so we don't release socket mid-execution
                let _ = tx.send(resp);

                if !is_streaming {
                    unlock();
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
