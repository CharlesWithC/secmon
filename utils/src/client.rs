use anyhow::{Result, anyhow, bail};
use crossbeam_channel::{Receiver, unbounded};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;

use secmon::models::hub::{
    ClientRequest, ClientResponse, ClientResponseError, Node, UNIX_KEEPALIVE_INTERVAL,
};
use secmon::models::node::NodeUpdate;
use secmon::models::packet::{ExecPayload, ExecStatus, ExecUpdatePayload};
use secmon::traits::iosered::IOSerialized;
use secmon::utils::get_socket_path;

pub type ExecUpdate = Result<(ExecStatus, Option<ExecUpdatePayload>)>;

/// Macro to match pattern and extract values from `ClientResponse`.
macro_rules! match_and_extract {
    ( $action:expr, $response:expr, $pattern:pat, $return:expr ) => {
        match $response {
            $pattern => Ok($return),
            ClientResponse::Error(err) => match err {
                ClientResponseError::NodeNotFound => {
                    Err(anyhow!("Unable to {}: Node not found", $action))
                }
                ClientResponseError::Generic(err) => Err(anyhow!("Unable to {}: {}", $action, err)),
            },
            _ => Err(anyhow!(
                "Unable to {}: Invalid hub daemon response: {}",
                $action,
                $response
            )),
        }
    };
}

/// Client socket to hub daemon, with built-in mutex to avoid data races.
pub struct ClientSocket {
    /// Socket stream.
    stream: Arc<Mutex<Option<UnixStream>>>,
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
            stream: Arc::new(Mutex::new(Some(stream))),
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
    }

    /// Wait for last request to complete and drop socket stream.
    pub fn wait(&self) {
        *self.stream.lock().unwrap() = None;
    }

    /// Sends `command` to hub in thread w/o blocking. Response streaming is supported.
    ///
    /// Returns `Receiver<ClientResponse>` that yields response until request is completed.
    ///
    /// If an error occurs while reading from stream, then channel is closed without warning.
    ///
    /// To ensure data integrity, sender errors are ignored while relaying response. The socket
    /// stream is locked until hub completes the request. Use `.shutdown()` to close the socket.
    ///
    /// Note: When calling this method directly, `KeepAlive` responses shall be ignored.
    pub fn request(&self, command: ClientRequest) -> Result<Receiver<ClientResponse>> {
        let (tx, rx) = unbounded::<ClientResponse>();

        let stream = self.stream.clone();
        let shutdown = self.shutdown.clone();
        thread::spawn(move || -> Result<()> {
            let stream = stream.lock().unwrap();
            let Some(mut stream) = stream.as_ref() else {
                bail!("Request aborted: Socket is closed");
            };

            if *shutdown.lock().unwrap() {
                bail!("Request aborted: Socket pending shutdown");
            }

            stream.write(&command)?;

            loop {
                // note: we will receive a message at least every UNIX_KEEPALIVE_INTERVAL
                let resp = stream.read::<ClientResponse>()?;

                if *shutdown.lock().unwrap() {
                    bail!("Request aborted: Socket pending shutdown");
                }

                let done = match resp {
                    ClientResponse::NodeExecUpdate { status, .. } => status != ExecStatus::Pending,
                    ClientResponse::NodeUpdate { .. } => false,
                    ClientResponse::KeepAlive => false,
                    _ => true,
                };

                // ignore channel error so we don't release socket mid-execution
                let _ = tx.send(resp);

                if done {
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
    pub fn request_blocking(&self, command: ClientRequest) -> Result<ClientResponse> {
        let rx = self.request(command)?;
        Ok(rx.recv()?)
    }

    /// Subscribes to `NodeUpdate`.
    ///
    /// Returns `Receiver<(serial: u32, NodeUpdate)>`.
    pub fn subscribe(&self) -> Result<Receiver<(u32, NodeUpdate)>> {
        let raw_rx = self.request(ClientRequest::Subscribe)?;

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

    /// Returns list of nodes identified by `query`, or all nodes if `query` is `None`.
    pub fn list_nodes(&self, query: Option<String>) -> Result<Vec<Node>> {
        let resp = self.request_blocking(ClientRequest::ListNodes { query })?;
        let nodes = match_and_extract!("list nodes", resp, ClientResponse::Nodes(nodes), nodes)?;
        Ok(nodes)
    }

    /// Executes `payload` on node identified by `node_serial`.
    ///
    /// Returns `Receiver<(status, Option<payload>)>` that yields response until request is completed.
    pub fn execute(&self, node_serial: u32, payload: ExecPayload) -> Result<Receiver<ExecUpdate>> {
        let raw_rx = self.request(ClientRequest::NodeExecute {
            node_serial,
            payload,
        })?;

        // thread to unpack `ClientResponse::RawResponse`
        let (tx, rx) = unbounded::<ExecUpdate>();
        thread::spawn(move || -> Result<()> {
            loop {
                let raw_resp = raw_rx.recv()?;
                match raw_resp {
                    ClientResponse::KeepAlive => {}
                    ClientResponse::NodeExecUpdate { status, payload } => {
                        let _ = tx.send(Ok((status, payload)));
                    }
                    ClientResponse::Error(e) => {
                        let _ = tx.send(Err(anyhow!(e)));
                    }
                    _ => {
                        let _ = tx.send(Err(anyhow!("Invalid node response: {raw_resp:?}")));
                    }
                }
            }
        });

        Ok(rx)
    }

    /// Executes `payload` on node identified by `node_serial`.
    ///
    /// Returns `(status, output)` where `status` is the first non-pending status, and
    /// `output` is aggregated from `ExecUpdatePayload::Line`. Non-`Line` payload is discarded.
    pub fn execute_blocking(
        &self,
        serial: u32,
        payload: ExecPayload,
    ) -> Result<(ExecStatus, String)> {
        let mut output: String = String::new();
        let rx = self.execute(serial, payload)?;

        loop {
            let (status, payload) = rx.recv()??;

            if let Some(ExecUpdatePayload::Line(s)) = payload {
                output += s.as_str();
                output += "\n";
            }

            if status != ExecStatus::Pending {
                // remove trailing \n
                return Ok((status, output[..output.len() - 1].to_owned()));
            }
        }
    }
}
