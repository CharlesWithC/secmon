use serde::{Deserialize, Serialize};
use std::fmt;

use crate::models::node::{NodeState, NodeUpdate};

/// Request sent from hub to node
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum Request {
    /// Request current node state
    ///
    /// Note: Technically there is no reason to use this request, since hub stores the
    /// state and client should simply request the data from hub.
    NodeState,

    /// Execute a preconfigured allowed command
    ///
    /// If `stream=false`, then a single `Result` will be responded when command completes.
    ///
    /// If `stream=true`, then `ResultStream` will be responded for each line of output, until
    /// command completes and a non-pending status with empty line data is returned.
    ///
    /// Note: `serial` set by client is ignored, as hub tracks serial centrally.
    Execute {
        serial: u32,
        command_label: String,
        stream: bool,
    },
}

impl fmt::Display for Request {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NodeState => write!(f, "Request::NodeState"),
            Self::Execute {
                serial,
                command_label,
                stream,
            } => {
                write!(
                    f,
                    "Request::Execute(serial={serial}, command_label={command_label:?}, stream={stream})",
                )
            }
        }
    }
}

/// Response sent from node to hub
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum Response {
    /// `KeepAlive` acknowledgement
    KeepAlive,

    /// Connection establishment
    ///
    /// If a node should update its hostname or group, it shall reconnect with new identity.
    Connect {
        hostname: String,
        group: Option<String>,
        reconnect: bool,
    },

    /// Full node state of all stored data, in response to `Request::NodeState`.
    ///
    /// Note: This may only be requested by `Request::NodeState`.
    NodeState(NodeState),

    /// Atomic update of node state, including tracked but not stored data
    ///
    /// Note: This is sent automatically and may not be requested manually.
    NodeUpdate(NodeUpdate),

    /// Full result of executing a command, in response to `Request::Execute`.
    ///
    /// Note: The result is only returned when the command completes.
    /// `ResultStatus` should not be `Pending` as streaming is not enabled.
    Result {
        serial: u32,
        status: ResultStatus,
        output: String,
    },

    /// Partial result of executing a command, in response to `Request::Execute`.
    ///
    /// Note: `ResultStatus` is `Pending` until the command completes, where
    /// an empty `Line` along with either `Success` or `Failure` is returned.
    ResultStream {
        serial: u32,
        status: ResultStatus,
        line: String,
    },

    /// Command has expired before it is sent to node.
    ///
    /// Note: This response is produced by hub.
    CommandExpired,

    /// Node disconnected when command is being executed.
    ///
    /// Note: This response is produced by hub.
    NodeDisconnected,
}

/// Status of a streamed result
#[derive(Serialize, Deserialize, Copy, Clone, PartialEq, Eq)]
pub enum ResultStatus {
    Pending,
    Timeout,
    Success,
    Failure,
}

impl fmt::Debug for ResultStatus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for ResultStatus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Timeout => write!(f, "timeout"),
            Self::Success => write!(f, "success"),
            Self::Failure => write!(f, "failure"),
        }
    }
}

impl fmt::Display for Response {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::KeepAlive => write!(f, "Response::KeepAlive"),
            Self::Connect {
                hostname,
                group,
                reconnect,
            } => write!(
                f,
                "Response::Connect(hostname={hostname:?}, group={group:?}, reconnect={reconnect})"
            ),
            Self::NodeState(node_state) => write!(f, "Response::{node_state}",),
            Self::NodeUpdate(update) => write!(f, "Response::{update}",),
            Self::Result {
                serial,
                status,
                output,
            } => {
                write!(
                    f,
                    "Response::Result(serial={serial}, status={status:?}, output={output:?})",
                )
            }
            Self::ResultStream {
                serial,
                status,
                line,
            } => {
                write!(
                    f,
                    "Response::ResultStream(serial={serial}, status={status:?}, line={line:?})",
                )
            }
            Self::CommandExpired => {
                write!(f, "Response::CommandExpired")
            }
            Self::NodeDisconnected => {
                write!(f, "Response::NodeDisconnected")
            }
        }
    }
}
