use anyhow::{Result, anyhow};
use std::os::unix::net::UnixStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use secmon::models::hub::{ClientCommand, ClientResponse, Node};
use secmon::models::packet::{Request, Response};
use secmon::traits::iosered::IOSerialized;
use secmon::utils::get_socket_path;

#[doc(hidden)]
#[macro_export]
macro_rules! __match_response {
    ( $action:expr, $response:expr, $pattern:pat, $return:expr ) => {
        match $response {
            $pattern => Ok($return),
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

/// Returns whether a client-hub request would result in streamed response.
pub fn is_streaming_command(command: &Request) -> bool {
    // we don't use catch-all to ensure this method is updated when a new response is added
    match command {
        Request::Execute { stream: true, .. } => true,
        Request::Execute { stream: false, .. } | Request::NodeState => false,
    }
}

/// Executes a command on hub and returns the response.
///
/// Note: `socket_path` may be used to override default path.
pub fn execute_command(
    socket_path: Option<&String>,
    command: &ClientCommand,
    expires_in: u64,
) -> Result<ClientResponse> {
    match UnixStream::connect(socket_path.cloned().unwrap_or(get_socket_path())) {
        Ok(ref mut stream) => {
            if expires_in != 0 {
                stream.set_read_timeout(Some(Duration::from_secs(expires_in)))?;
            }
            stream.write(command)?;
            match stream.read::<ClientResponse>().map(Ok) {
                Ok(resp) => resp,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err(anyhow!("timeout")),
                Err(e) => Err(e)?,
            }
        }
        Err(e) => Err(anyhow!("Unable to connect to hub daemon: {e}")),
    }
}

/// *With `socket_path` override*
///
/// Returns result of finding nodes based on query.
pub fn find_nodes_override(socket_path: Option<&String>, query: String) -> Result<Vec<Node>> {
    let resp = execute_command(socket_path, &ClientCommand::FindNodes { query }, 0)?;
    let nodes = match_response!("find nodes", resp, ClientResponse::Nodes(nodes), nodes)?;
    Ok(nodes)
}

/// Returns result of finding nodes based on query.
pub fn find_nodes(query: String) -> Result<Vec<Node>> {
    find_nodes_override(None, query)
}

/// *With `socket_path` override*
///
/// Returns all nodes connected to hub.
pub fn list_nodes_override(socket_path: Option<&String>) -> Result<Vec<Node>> {
    let resp = execute_command(socket_path, &ClientCommand::ListNodes, 0)?;
    let nodes = match_response!("list nodes", resp, ClientResponse::Nodes(nodes), nodes)?;
    Ok(nodes)
}

/// Returns all nodes connected to hub.
pub fn list_nodes() -> Result<Vec<Node>> {
    list_nodes_override(None)
}

/// *With `socket_path` override*
///
/// Executes command on a specific node with given serial and returns result.
///
/// Note: Streaming result is not enabled. This will block until command execution completes.
pub fn raw_command_override(
    socket_path: Option<&String>,
    serial: u32,
    command: Request,
    expires_in: u64,
) -> Result<Response> {
    let raw_resp = execute_command(
        socket_path,
        &ClientCommand::RawCommand {
            node_serial: serial,
            command,
            expire_time: match expires_in {
                0 => UNIX_EPOCH,
                _ => SystemTime::now() + Duration::from_secs(expires_in),
            },
        },
        expires_in,
    )?;
    let response = match_response!(
        "raw command",
        raw_resp,
        ClientResponse::RawResponse(response),
        response
    )?;
    Ok(response)
}

/// Executes command on a specific node with given serial and returns result.
///
/// Note: Streaming result is not enabled. This will block until command execution completes.
pub fn raw_command(serial: u32, command: Request, expires_in: u64) -> Result<Response> {
    raw_command_override(None, serial, command, expires_in)
}
