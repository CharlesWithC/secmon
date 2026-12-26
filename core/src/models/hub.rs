use chrono::DateTime;
use chrono::offset::Utc;
use crossbeam_channel::Sender;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::models::node::{NodeUpdate, Sessions, WgPeers};
use crate::models::packet::{ExecPayload, ExecStatus, ExecUpdatePayload};
use crate::utils::get_vec_len;

/// Time between `KeepAlive` messages sent to client.
///
/// Hub uses `KeepAlive` to probe whether unix socket is still alive,
/// and client may use it to check whether hub has closed connection.
///
/// Note: This is only used in response to `Subscribe` and `RawCommand`.
pub const UNIX_KEEPALIVE_INTERVAL: Duration = //
    if cfg!(feature = "frequent-keepalive") {
        Duration::from_millis(500)
    } else {
        Duration::from_secs(5)
    };

/// Represents command sent in channel between local command handler and remote node handler.
///
/// `Sender<_>` is a one-time channel for node handler to return response to.
///
/// This is as if sending a mail with a return envelop attached.
pub type ChannelPacket = (ExecPayload, Sender<(ExecStatus, Option<ExecUpdatePayload>)>);
/// Represents a list of connected nodes.
///
/// `Sender<ChannelPacket>` is a long-living channel to send local commands to remote node handler.
///
/// This is as if telling someone your mail carrier's name who would deliver mails to you.
///
/// Note: When node disconnects, channel is set to `None` during grace period before node is removed.
pub type HubNodes = Vec<(Node, Option<Sender<ChannelPacket>>)>;
/// Represents a list of subscribed clients to send `NodeUpdate` to.
///
/// This is as if providing an email address to subscribe to a mail list.
pub type SubscribedClients = Vec<Sender<(u32, NodeUpdate)>>;
pub type HubState = (u32, HubNodes, SubscribedClients); // (counter, nodes, subscribers)
pub type HubStateMutex = Arc<Mutex<HubState>>;
pub type CleanupStateMutex = Arc<(Mutex<Vec<(u32, Instant)>>, Condvar)>; // (serial, expire-time)

/// Instance of a node
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Node {
    /// Whether node is connected. Note: Disconnected nodes are removed after grace period.
    pub connected: bool,
    pub serial: u32,
    pub address: SocketAddr,
    pub hostname: String,
    pub group: Option<String>,
    /// User sessions
    pub sessions: Sessions,
    /// WireGuard peers
    pub wg_peers: WgPeers,
    /// Last `NodeUpdate`
    pub last_update: SystemTime,
    /// Last `KeepAlive`
    ///
    /// Note: Node should send `KeepAlive` based on an independent timer.
    pub last_keepalive: SystemTime,
}

impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Node(serial={}, hostname={:?}, group={:?}, address={:?}, sessions[{}], wg_peers[{}], last_update={:?}, last_keepalive={:?})",
            self.serial,
            self.hostname,
            self.group,
            self.address.to_string(),
            get_vec_len(&self.sessions),
            get_vec_len(&self.wg_peers),
            DateTime::<Utc>::from(self.last_update)
                .format("%F %T")
                .to_string(),
            DateTime::<Utc>::from(self.last_keepalive)
                .format("%F %T")
                .to_string(),
        )
    }
}

/// Request sent from client to hub.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum ClientRequest {
    /// Subscribe to node state updates.
    ///
    /// Note: Subsequent `ClientCommand`s are ignored.
    Subscribe,

    /// Lists nodes identified by `query`, or all nodes if `query` is `None`.
    ListNodes { query: Option<String> },

    /// Execute a command on a node.
    NodeExecute {
        node_serial: u32,
        payload: ExecPayload,
    },
}

impl fmt::Display for ClientRequest {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Subscribe => write!(f, "ClientRequest::Subscribe"),
            Self::ListNodes { query } => {
                write!(f, "ClientRequest::FindNodes(query={query:?})")
            }
            Self::NodeExecute {
                node_serial,
                payload,
            } => {
                write!(
                    f,
                    "ClientRequest::NodeExecute(node_serial={}, payload={})",
                    node_serial, payload,
                )
            }
        }
    }
}

/// Response sent from hub to client.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum ClientResponse {
    /// Message to check liveliness of unix socket while hub is blocked by
    /// another request, i.e. `Subscribe` or `NodeExecute`, when hub is not
    /// actively reading from socket, and may only write into socket when
    /// node sends an update.
    KeepAlive,

    /// Node state update in response to `ClientRequest::Subscribe`.
    NodeUpdate { node_serial: u32, data: NodeUpdate },

    /// A list of nodes in response to `ClientRequest::ListNodes`.
    Nodes(Vec<Node>),

    /// Command execution update in response to `ClientRequest::NodeExecute`.
    NodeExecUpdate {
        status: ExecStatus,
        payload: Option<ExecUpdatePayload>,
    },

    /// An error occurred while processing some `ClientRequest`.
    Error(ClientResponseError),
}

impl fmt::Display for ClientResponse {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::KeepAlive => write!(f, "ClientResponse::KeepAlive"),
            Self::NodeUpdate { node_serial, data } => write!(
                f,
                "ClientResponse::NodeUpdate(node_serial={node_serial}, data={data})"
            ),
            Self::Nodes(nodes) => {
                write!(f, "ClientResponse::Nodes(nodes={nodes:?})")
            }
            Self::NodeExecUpdate { status, payload } => {
                write!(
                    f,
                    "ClientResponse::NodeExecUpdate(status={status}, payload={payload:?})"
                )
            }
            Self::Error(error) => {
                write!(f, "ClientResponse::Error(error={error:?})")
            }
        }
    }
}

/// Error response sent from hub to client.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum ClientResponseError {
    NodeNotFound,
    Generic(String),
}

impl fmt::Display for ClientResponseError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NodeNotFound => write!(f, "NodeNotFound"),
            Self::Generic(error) => write!(f, "{error:?}"),
        }
    }
}
