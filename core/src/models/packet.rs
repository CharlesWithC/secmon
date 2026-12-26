use serde::{Deserialize, Serialize};
use std::fmt;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

use crate::models::node::NodeUpdate;

/// Message between hub and node.
///
/// Type of messages:
/// - H: hub->node only
/// - N: node->hub only
/// - X: hub<->node (i.e. both hub and node may send the message)
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum Message {
    /// \[Type: N\] Heartbeat sent every `TCP_KEEPALIVE_INTERVAL`.
    KeepAlive,

    /// \[Type: X\] Handshake when connection is established.
    Connect {
        hostname: String,
        group: Option<String>,
        reconnect: bool,
    },

    /// \[Type: N\] Node is shutting down gracefully.
    Shutdown { reason: ShutdownReason },

    /// \[Type: N\] Atomic update of changed node state and tracked-only data.
    NodeUpdate(NodeUpdate),

    /// \[Type: H\] Execute a command.
    Execute { serial: u32, payload: ExecPayload },

    /// \[Type: N\] Partial result of executing a command.
    ExecUpdate(ExecUpdate),
}

impl fmt::Display for Message {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::KeepAlive => write!(f, "Message::KeepAlive"),
            Self::Connect {
                hostname,
                group,
                reconnect,
            } => write!(
                f,
                "Message::Connect(hostname={hostname:?}, group={group:?}, reconnect={reconnect})"
            ),
            Self::Shutdown { reason } => write!(f, "Message::Shutdown(reason={reason})"),
            Self::NodeUpdate(update) => write!(f, "Message::{update}"),
            Self::Execute { serial, payload } => {
                write!(f, "Message::Execute(serial={serial}, payload={payload})")
            }
            Self::ExecUpdate(update) => write!(f, "Message::{update}"),
        }
    }
}

/// Reason of graceful shutdown.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum ShutdownReason {
    SIGTERM,
    SIGINT,
}

impl fmt::Display for ShutdownReason {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::SIGTERM => write!(f, "SIGTERM"),
            Self::SIGINT => write!(f, "SIGINT"),
        }
    }
}

/// Partial result of executing a command.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ExecUpdate {
    pub serial: u32,
    pub status: ExecStatus,
    pub payload: Option<ExecUpdatePayload>,
}

impl fmt::Display for ExecUpdate {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "ExecUpdate(serial={}, status={:?}, payload={:?})",
            self.serial, self.status, self.payload
        )
    }
}

/// Payload of `Message::Execute`.
#[derive(Serialize, Deserialize, Clone)]
pub enum ExecPayload {
    /// Label of a whitelisted command.
    Label(String),
}

impl fmt::Debug for ExecPayload {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for ExecPayload {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Label(data) => write!(f, "{data}"),
        }
    }
}

/// Payload of `Message::ExecUpdate`.
#[derive(Serialize, Deserialize, Clone)]
pub enum ExecUpdatePayload {
    /// A line of output.
    Line(String),
    /// Unix process exit code; Used with `ExecStatus::Failure`.
    ExitCode(i32),
    /// Unix kill signal; Used with `ExecStatus::Failure`.
    KillSignal(i32),
}

impl fmt::Debug for ExecUpdatePayload {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for ExecUpdatePayload {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Line(data) => write!(f, "{data}"),
            Self::ExitCode(code) => write!(f, "Exited with code {code}"),
            Self::KillSignal(sig) => write!(f, "Killed by {}", ExitStatus::from_raw(*sig)),
        }
    }
}

/// Status of `Message::ExecUpdate`.
#[derive(Serialize, Deserialize, Copy, Clone, PartialEq, Eq)]
pub enum ExecStatus {
    /// Command execution in progress; Expect subsequent updates.
    Pending,
    /// Command execution did not finish within time limit.
    Timeout,
    /// Command execution completed successfully.
    Success,
    /// Command execution failed with an error.
    Failure,
    /// Node disconnected during command execution; Only produced by hub daemon.
    Disconnected,
}

impl fmt::Debug for ExecStatus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for ExecStatus {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Timeout => write!(f, "timeout"),
            Self::Success => write!(f, "success"),
            Self::Failure => write!(f, "failure"),
            Self::Disconnected => write!(f, "disconnected"),
        }
    }
}
