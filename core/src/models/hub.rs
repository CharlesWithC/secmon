use chrono::DateTime;
use chrono::offset::Utc;
use crossbeam_channel::Sender;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::SocketAddr;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::models::node::{NodeUpdate, Sessions, WgPeers};
use crate::models::packet::{Request, Response};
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

/// Represents command sent in channel between local command and remote node handler.
///
/// `Sender<Response>` is a one-time channel for node handler to return response to.
///
/// `Option<SystemTime>` (if `Some`) decides past what time should a channel packet be ignored.
///
/// This is as if sending a mail with a return envelop attached.
pub type ChannelPacket = (Request, Sender<Response>, Option<SystemTime>);
/// Represents a vector of connected nodes.
///
/// `Sender<ChannelPacket>` is a long-living channel to send local commands to.
///
/// This is as if telling someone your mail carrier's name who would deliver mails to you.
///
/// Note: When node disconnects, channel will be set to `None`, before grace period passes and node is removed.
pub type HubNodes = Vec<(Node, Option<Sender<ChannelPacket>>)>;
/// Represents a vector of subscribed clients.
///
/// Client adds a Sender here and retains the Receiver to receive updates.
///
/// If Sender errors (i.e. client disconnects), then the Sender is removed from the vector.
///
/// This is as if providing an email address to subscribe to a mail list.
pub type SubscribedClients = Vec<Sender<(u32, NodeUpdate)>>;
pub type HubState = (u32, HubNodes, SubscribedClients); // (counter, nodes, subscribers)
pub type HubStateMutex = Arc<Mutex<HubState>>;
pub type CleanupStateMutex = Arc<(Mutex<Vec<(u32, Instant)>>, Condvar)>; // (serial, expire-time)

/// Instance of a node
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Node {
    /// Serial number of node
    pub serial: u32,
    /// Socket address of node
    pub address: SocketAddr,
    /// Hostname of node
    pub hostname: String,
    /// Group of node
    pub group: Option<String>,
    /// User sessions collected by node
    pub sessions: Sessions,
    /// WireGuard peers collected by node
    pub wg_peers: WgPeers,
    /// Last state update received from node
    pub last_state_update: SystemTime,
    /// Whether node is connected (disconnected nodes are removed after grace period)
    pub connected: bool,
    /// Last `KeepAlive` received from node
    ///
    /// Note: This only tracks `KeepAlive` and not any other types of messages.
    /// Node should send `KeepAlive` based on an independent timer.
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
            DateTime::<Utc>::from(self.last_state_update)
                .format("%F %T")
                .to_string(),
            DateTime::<Utc>::from(self.last_keepalive)
                .format("%F %T")
                .to_string(),
        )
    }
}

/// Command sent from client to hub
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum ClientCommand {
    /// Subscribe to node state updates
    ///
    /// Note: Client may not "unsubscribe" without closing connection.
    /// A separate connection should be used for other requests to avoid
    /// subscription updates from interleving with other responses.
    Subscribe,

    /// List all recently connected nodes
    ListNodes,

    /// Finds a list of nodes based on query string
    FindNodes { query: String },

    /// Raw command to be directly relayed to node
    RawCommand {
        node_serial: u32,
        command: Request,
        expire_time: Option<SystemTime>,
    },
}

impl fmt::Display for ClientCommand {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Subscribe => write!(f, "ClientCommand::Subscribe"),
            Self::ListNodes => write!(f, "ClientCommand::ListNodes"),
            Self::FindNodes { query } => {
                write!(f, "ClientCommand::FindNodes(query={query:?})")
            }
            Self::RawCommand {
                node_serial,
                command,
                expire_time,
            } => {
                write!(
                    f,
                    "ClientCommand::RawCommand(node_serial={}, command={}, expire_time={:?})",
                    node_serial,
                    command,
                    match expire_time {
                        Some(expire_time) => DateTime::<Utc>::from(*expire_time)
                            .format("%F %T")
                            .to_string(),
                        None => "none".to_owned(),
                    },
                )
            }
        }
    }
}

/// Result of processing a client command
#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum ClientResponse {
    /// Message to check if unix socket is still alive.
    ///
    /// Only used in response to `Subscribe` and `RawCommand`. Should be ignored by client.
    KeepAlive,

    /// Node state update, including tracked but not stored state
    NodeUpdate { node_serial: u32, data: NodeUpdate },

    /// A list of nodes
    Nodes(Vec<Node>),

    /// A single node
    Node(Node),

    /// Raw response directly relayed from node
    RawResponse(Response),

    /// Node not found
    NodeNotFound,

    /// Generic error
    Error(String),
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
                write!(f, "ClientResponse::Nodes(len={})", nodes.len())
            }
            Self::Node(node) => write!(f, "ClientResponse::{node}"),
            Self::RawResponse(response) => {
                write!(f, "ClientResponse::RawResponse(response={response})")
            }
            Self::NodeNotFound => {
                write!(f, "ClientResponse::NodeNotFound")
            }
            Self::Error(error) => {
                write!(f, "ClientResponse::Error(error={error:?})")
            }
        }
    }
}
