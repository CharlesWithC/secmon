// Note: By default, config is NOT serializable.
// Re-serialized config may not be the same as the original config, since
// defaults are filled and `HashMap` does not preserve ordering.
// Overridable by `config-serialization` feature for debug/testing purposes

use gethostname::gethostname;
use serde::{Deserialize, Deserializer, de::Error};
use std::collections::HashMap;
use std::fmt;
use std::hash::Hash;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::OnceLock;

#[cfg(feature = "config-serialization")]
use serde::{Serialize, Serializer};

use crate::crypto::Key;

pub static CONFIG: OnceLock<Config> = OnceLock::new();

const DEFAULT_IP: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
const DEFAULT_PORT: u16 = 9992;

/// Macro for getting hub/node/client config.
///
/// Note: `CONFIG` must be imported locally.
#[doc(hidden)]
#[macro_export]
macro_rules! __get_config {
    ( $field: ident ) => {
        &CONFIG
            .get()
            .expect("Unable to read global config variable")
            .$field
    };
}
pub use crate::__get_config as get_config;

#[derive(Debug, Clone, Deserialize, Default)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(default)]
pub struct Config {
    pub hub: HubConfig,
    pub node: NodeConfig,
    pub client: ClientConfig,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(default, deny_unknown_fields)]
pub struct HubConfig {
    pub bind_ip: IpAddr,
    pub bind_port: u16,

    /// Time (in seconds) before a disconnected node is removed, if not replaced.
    pub disconnect_grace_period: u64,

    /// Whether hostnames can be assumed to be unique.
    ///
    /// If true, replace a disconnected node if it reconnects with the same hostname.
    ///
    /// Otherwise, treat all new connections as new nodes.
    ///
    /// Note: If this is `true` but there are nodes with same hostname, then they would contend and break each other's connection.
    pub assume_hostname_unique: bool,

    /// Noise protocol configuration.
    pub noise: HubNoise,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            bind_ip: DEFAULT_IP,
            bind_port: DEFAULT_PORT,
            disconnect_grace_period: 300,
            assume_hostname_unique: true,
            noise: HubNoise::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(default, deny_unknown_fields)]
pub struct HubNoise {
    /// Whether to enable noise protocol.
    ///
    /// If false, then data is transmitted in plaintext.
    ///
    /// Note: keys in configuration are still parsed even if `enable=false`.
    /// Use empty strings or omit attributes for keys to avoid parsing errors.
    pub enable: bool,

    /// Required private key for hub.
    ///
    /// A keypair may be generated with `secmon genkey pair`.
    pub private_key: Key,

    /// Optional preshared key. This may be generated with `secmon genkey psk`.
    ///
    /// If specified, then all nodes must use the same preshared key, and
    /// authenticated encryption is enabled from the first message.
    ///
    /// This allows blocking external nodes even without `use_whitelist`.
    pub preshared_key: Key,

    /// Whether to use a whitelist of nodes.
    ///
    /// If true, then `node_whitelist` must be set.
    ///
    /// If false, then any node with preshared key (if applicable) may connect to the hub.
    pub use_whitelist: bool,

    /// Hostname-publickey dictionary of whitelisted nodes.
    ///
    /// Note: We store {key: hostname} in memory to facilitate efficient lookup on new connections.
    #[serde(
        serialize_with = "ser_inverted_hashmap",
        deserialize_with = "de_inverted_hashmap"
    )]
    pub node_whitelist: HashMap<Key, String>,
}

#[expect(clippy::derivable_impls, reason = "explicit defaults for consistency")]
impl Default for HubNoise {
    fn default() -> Self {
        Self {
            enable: false,
            private_key: Key::default(),
            preshared_key: Key::default(),
            use_whitelist: false,
            node_whitelist: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    pub hub_ip: IpAddr,
    pub hub_port: u16,

    /// Whether to automatically reconnect, if disconnected from hub
    pub reconnect: bool,

    /// Optional custom hostname.
    ///
    /// If empty or not set, system hostname is used.
    ///
    /// Note: hostname should not start with '-' to avoid conflicting with command line arguments.
    #[serde(default = "default_hostname", deserialize_with = "de_hostname")]
    pub hostname: String,

    /// Optional group name.
    ///
    /// If empty or not set, no group is set.
    ///
    /// Note: group name should not start with '-' to avoid conflicting with command line arguments.
    #[serde(
        serialize_with = "ser_none_as_empty",
        deserialize_with = "de_empty_as_none"
    )]
    pub group: Option<String>,

    /// Resources to monitor.
    ///
    /// Accepted resources: "who", "wg", "auth".
    pub resources: Vec<NodeResource>,

    /// Time (in seconds) to wait when executing a command, before killing the child process. Use 0 to disable.
    pub command_execute_timeout: u64,

    /// Label-command dictionary of whitelisted commands.
    ///
    /// Label should not start with '-' to avoid conflicting with command line arguments.
    ///
    /// Command output should be smaller than 63.98MB, otherwise transmitting the result might cause a panic.
    /// This is only applicable to non-streamed output, and the size is set by `NOISE_MAX_CHUNK` in `crypto.rs`.
    #[serde(deserialize_with = "de_hashmap_key_no_leading_dash")]
    pub command_allowlist: HashMap<String, String>,

    /// Noise protocol configuration.
    pub noise: NodeNoise,
}

impl Default for NodeConfig {
    fn default() -> Self {
        Self {
            hub_ip: DEFAULT_IP,
            hub_port: DEFAULT_PORT,
            reconnect: true,
            hostname: gethostname().to_string_lossy().into_owned(),
            group: None,
            resources: Vec::new(),
            command_execute_timeout: 0,
            command_allowlist: HashMap::new(),
            noise: NodeNoise::default(),
        }
    }
}

#[derive(Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(rename_all = "lowercase")]
pub enum NodeResource {
    Who,
    Wg,
    Auth,
}

impl fmt::Debug for NodeResource {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_string())
    }
}

impl fmt::Display for NodeResource {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Who => "who",
                Self::Wg => "wg",
                Self::Auth => "auth",
            }
        )
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(default, deny_unknown_fields)]
pub struct NodeNoise {
    /// Whether to enable noise protocol.
    ///
    /// If false, then data is transmitted in plaintext.
    ///
    /// Note: keys in configuration are still parsed even if `enable=false`.
    /// Use empty strings or omit attributes for keys to avoid parsing errors.
    pub enable: bool,

    /// Required private key for node.
    ///
    /// A keypair may be generated with `secmon genkey pair`.
    pub private_key: Key,
    /// Required public key from hub.
    pub hub_public_key: Key,

    /// Optional preshared key.
    ///
    /// The key must be the same as the one specified in hub config.
    ///
    /// If specified, then authenticated encryption is enabled from the first message.
    ///
    /// This allows blocking unwanted nodes even without `use_whitelist`.
    pub preshared_key: Key,
}

#[expect(clippy::derivable_impls, reason = "explicit defaults for consistency")]
impl Default for NodeNoise {
    fn default() -> Self {
        Self {
            enable: false,
            private_key: Key::default(),
            hub_public_key: Key::default(),
            preshared_key: Key::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(default, deny_unknown_fields)]
pub struct ClientConfig {
    /// Time (in seconds) to wait when node is executing a command, before aborting execution. Use 0 to disable.
    pub node_wait_timeout: u64,

    /// Key to order nodes, choose from: serial, address, hostname.
    ///
    /// Note: group takes precedence in ordering, i.e. nodes are sorted by group first, then by the key below;
    /// string order is used for address and hostname.
    pub node_order_key: NodeOrderKey,

    /// List of node hostnames to override node order.
    ///
    /// Deserialized as a dictionary of `{hostname: index}` for efficient sorting.
    ///
    /// Nodes in list will have fixed order, and nodes not in list will be placed after nodes in list,
    /// sorted by 'node_order_key'.
    #[serde(
        serialize_with = "ser_hashmap_to_list",
        deserialize_with = "de_list_to_hashmap"
    )]
    pub node_order_override: HashMap<String, usize>,

    /// List of groups to override group order.
    ///
    /// Deserialized as a dictionary of `{group: index}` for efficient sorting.
    ///
    /// Groups in list will have fixed order, and groups not in list will be placed after groups in list,
    /// sorted by string order.
    #[serde(
        serialize_with = "ser_hashmap_to_list",
        deserialize_with = "de_list_to_hashmap"
    )]
    pub group_order_override: HashMap<String, usize>,
}

#[derive(Debug, Clone, Deserialize)]
#[cfg_attr(feature = "config-serialization", derive(Serialize))]
#[serde(rename_all = "kebab-case")]
pub enum NodeOrderKey {
    Serial,
    Address,
    Hostname,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            node_wait_timeout: 0,
            node_order_key: NodeOrderKey::Hostname,
            node_order_override: HashMap::new(),
            group_order_override: HashMap::new(),
        }
    }
}

/// Helper function to deserialize empty string as `None`.
fn de_empty_as_none<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let s = Option::<String>::deserialize(d)?;
    Ok(s.filter(|s| !s.is_empty()))
}

/// Helper function to serialize `None` as an empty string.
#[cfg(feature = "config-serialization")]
fn ser_none_as_empty<S>(v: &Option<String>, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    s.serialize_str(v.as_deref().unwrap_or(""))
}

/// Helper function to deserialize `{k: v}` hashmap as `{v: k}`.
fn de_inverted_hashmap<'de, D, K, V>(d: D) -> Result<HashMap<K, V>, D::Error>
where
    D: Deserializer<'de>,
    K: Deserialize<'de> + Eq + Hash,
    V: Deserialize<'de> + Eq + Hash,
{
    let s = HashMap::<V, K>::deserialize(d)?;
    let n = s.len();
    let t: HashMap<K, V> = s.into_iter().map(|(v, k)| (k, v)).collect();
    if n != t.len() {
        return Err(D::Error::custom(
            "duplicate value found in dictionary {key: value}",
        ));
    }
    Ok(t)
}

/// Helper function to serialize `{k: v}` hashmap as `{v: k}`.
#[cfg(feature = "config-serialization")]
fn ser_inverted_hashmap<S, K, V>(m: &HashMap<K, V>, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    K: Serialize,
    V: Serialize,
{
    s.collect_map(m.iter().map(|(k, v)| (v, k)))
}

/// Helper function to deserialize `[v]` list as `{v: idx}` hashmap.
///
/// Note: Only first entry is taken for duplicate entries.
fn de_list_to_hashmap<'de, D, V>(deserializer: D) -> Result<HashMap<V, usize>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de> + Eq + Hash,
{
    let l = Vec::<V>::deserialize(deserializer)?;
    let mut map = HashMap::new();
    for (idx, v) in l.into_iter().enumerate() {
        map.entry(v).or_insert(idx);
    }
    Ok(map)
}

/// Helper function to serialize `{v: idx}` hashmap as `[v]` list ordered by idx.
#[cfg(feature = "config-serialization")]
fn ser_hashmap_to_list<S, V>(m: &HashMap<V, usize>, s: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    V: Serialize,
{
    let mut l: Vec<(&V, usize)> = m.iter().map(|(v, &i)| (v, i)).collect();
    l.sort_unstable_by_key(|&(_, i)| i);
    s.collect_seq(l.into_iter().map(|(v, _)| v))
}

/// Helper function to deserialize string that should not have a leading dash.
///
/// A deserialization error is raised if the value leads with "-".
fn de_no_leading_dash<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let s = String::deserialize(deserializer)?;
    if s.starts_with('-') {
        return Err(D::Error::custom(format!(
            "value must not start with '-': {s:?}"
        )));
    }
    Ok(s)
}

/// Helper function to deserialize `{k: v}` hashmap where `k` should not have a leading dash.
fn de_hashmap_key_no_leading_dash<'de, D, V>(
    deserializer: D,
) -> Result<HashMap<String, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de> + Ord,
{
    let map = HashMap::<String, V>::deserialize(deserializer)?;
    for k in map.keys() {
        if k.starts_with('-') {
            return Err(D::Error::custom(format!(
                "value must not start with '-': {k:?}"
            )));
        }
    }
    Ok(map)
}

/// Helper function to get default hostname.
///
/// Default hostname is used when hostname is not set or empty.
fn default_hostname() -> String {
    gethostname().to_string_lossy().into_owned()
}

/// Helper function to deserialize hostname.
///
/// If hostname is empty, this overwrites it with default hostname.
///
/// Note: This does not handle when hostname is not set, which is handled by `default` instead.
fn de_hostname<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let s = de_no_leading_dash(deserializer)?;
    Ok(if s.is_empty() { default_hostname() } else { s })
}
