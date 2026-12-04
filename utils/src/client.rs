use anyhow::Result;
use crossbeam_channel::{Receiver, unbounded};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::SystemTime;

use secmon::models::hub::{ClientCommand, ClientResponse, Node};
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
pub struct ClientSocket(Arc<Mutex<UnixStream>>);

impl ClientSocket {
    /// Creates a new socket connection to hub daemon with default socket path.
    pub fn new() -> Result<Self> {
        let stream = UnixStream::connect(get_socket_path())?;
        Ok(ClientSocket(Arc::new(Mutex::new(stream))))
    }

    /// Creates a new socket connection to hub daemon with custom socket path.
    pub fn from_path(socket_path: String) -> Result<Self> {
        let stream = UnixStream::connect(socket_path)?;
        Ok(ClientSocket(Arc::new(Mutex::new(stream))))
    }

    /// Sends `command` to hub in thread w/o blocking. Response streaming is supported.
    ///
    /// Returns `Receiver<ClientResponse>` that yields response until request is completed.
    ///
    /// If an error occurs while reading from socket stream, then response stops early without warning.
    /// Thus, response consumer shall check validity and completeness of the response.
    ///
    /// Note: This locks internal mutex on socket, so no requests can be processed simultaneously.
    pub fn request(&self, command: ClientCommand) -> Result<Receiver<ClientResponse>> {
        let (tx, rx) = unbounded::<ClientResponse>();

        let mutex = self.0.clone();
        thread::spawn(move || -> Result<()> {
            let mut stream = mutex.lock().unwrap();

            stream.write(&command)?;

            loop {
                let resp = stream.read::<ClientResponse>()?;

                let is_streaming = match resp {
                    ClientResponse::RawResponse(ref resp) => is_streaming_response(resp),
                    ClientResponse::NodeUpdate { .. } => true,
                    _ => false,
                };

                // ignore channel error so we don't release socket half-way
                let _ = tx.send(resp);

                if !is_streaming {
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
        let resp = self.request_blocking(ClientCommand::RawCommand {
            node_serial: serial,
            command: Request::Execute {
                serial,
                command_label,
                stream: false,
            },
            expire_time,
        })?;

        let response = match_response!(
            "execute",
            resp,
            ClientResponse::RawResponse(response),
            response
        )?;

        Ok(response)
    }
}
