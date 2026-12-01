use secmon::config;
use secmon::crypto::Key;
use secmon::utils::{gen_keypair, gen_psk};

pub const NODE_HOSTNAME: &str = "fury";

/// Generates and returns config for hub and node.
///
/// Return value is a tuple: (hub string config, hub raw config, node string config, node raw config).
pub fn config_full(
    enable_noise: bool,
    enable_noise_psk: bool,
    enable_node_whitelist: bool,
) -> (String, config::HubConfig, String, config::NodeConfig) {
    let port = portpicker::pick_unused_port().expect("no ports free");

    let mut hub_public_key: Option<Key> = None;
    let mut preshared_key: Option<Key> = None;
    let mut cfg_hub_str = String::from("[hub]\n");
    let mut cfg_hub_raw = config::HubConfig::default();
    cfg_hub_str += format!("bind_port = {port}\n").as_str();
    cfg_hub_raw.bind_port = port;
    if enable_noise {
        let (noise_str, noise_raw, public_key) = config_hub_noise(enable_noise, enable_noise_psk);
        hub_public_key = public_key;
        preshared_key = Some(noise_raw.preshared_key);
        cfg_hub_str += noise_str.as_str();
        cfg_hub_raw.noise = noise_raw;
    }

    let mut node_public_key: Option<Key> = None;
    let mut cfg_node_str = String::from("[node]\n");
    let mut cfg_node_raw = config::NodeConfig::default();
    cfg_node_str += format!("hub_port = {port}\n").as_str();
    cfg_node_str += format!("hostname = {NODE_HOSTNAME:?}\n").as_str();
    cfg_node_raw.hub_port = port;
    cfg_node_raw.hostname = NODE_HOSTNAME.to_owned();
    if enable_noise {
        let (noise_str, noise_raw, public_key) =
            config_node_noise(enable_noise, hub_public_key, preshared_key);
        node_public_key = public_key;
        cfg_node_str += noise_str.as_str();
        cfg_node_raw.noise = noise_raw;
    }

    if enable_node_whitelist {
        let (whitelist_str, whitelist_raw) = config_hub_node_whitelist(
            cfg_hub_str,
            cfg_hub_raw.noise,
            NODE_HOSTNAME.to_owned(),
            node_public_key.unwrap(),
        );
        cfg_hub_str = whitelist_str;
        cfg_hub_raw.noise = whitelist_raw;
    }

    (cfg_hub_str, cfg_hub_raw, cfg_node_str, cfg_node_raw)
}

/// Generates and returns config for `[hub.noise]` section.
///
/// Return value is a tuple: (string config, raw config, public key if applicable).
///
/// If `enabled=false`, then noise is disabled and no keys are set.
///
/// If `psk=false`, then preshared key is not set.
pub fn config_hub_noise(
    enable: bool,
    enabled_psk: bool,
) -> (String, config::HubNoise, Option<Key>) {
    let mut cfg_str = String::from("[hub.noise]\n");
    let mut cfg_raw = config::HubNoise::default();
    if !enable {
        // default config has noise disabled
        return (cfg_str, cfg_raw, None);
    }

    cfg_str += "enable = true\n";
    cfg_raw.enable = true;

    let (private, public) = gen_keypair();
    cfg_str += format!("private_key = \"{private}\"\n").as_str();
    cfg_raw.private_key = private;

    if enabled_psk {
        let preshared = gen_psk();
        cfg_str += format!("preshared_key = \"{preshared}\"\n").as_str();
        cfg_raw.preshared_key = preshared;
    }

    (cfg_str, cfg_raw, Some(public))
}

/// Returns updated hub config with `[hub.noise.node_whitelist]`, given a config without node whitelist.
///
/// Return value is a tuple: (updated string config, noise section of raw config).
///
/// Note: Last section in input config should be `[hub.noise]`, and `use_whitelist` should not be set,
///       otherwise string config will be corrupted.
///
/// Note: This only supports one node as we will only use one node in testing.
pub fn config_hub_node_whitelist(
    cfg_str: String,
    cfg_raw: config::HubNoise,
    node_hostname: String,
    node_public_key: Key,
) -> (String, config::HubNoise) {
    let mut cfg_str = cfg_str;
    let mut cfg_raw = cfg_raw;

    cfg_str += "use_whitelist = true\n";
    cfg_str += "[hub.noise.node_whitelist]\n";
    cfg_str += format!("{node_hostname} = \"{node_public_key}\"\n").as_str();

    cfg_raw.use_whitelist = true;
    cfg_raw
        .node_whitelist
        .insert(node_public_key, node_hostname);

    (cfg_str, cfg_raw)
}

/// Generates and returns config for `[node.noise]` section.
///
/// Return value is a tuple: (string config, raw config, public key if applicable).
///
/// If `enabled=false`, then noise is disabled and no keys are set.
///
/// If `enable=true`, then `hub_public_key` must be set.
///
/// `preshared_key` is optional and depends on hub config.
pub fn config_node_noise(
    enable: bool,
    hub_public_key: Option<Key>,
    preshared_key: Option<Key>,
) -> (String, config::NodeNoise, Option<Key>) {
    let mut cfg_str = String::from("[node.noise]\n");
    let mut cfg_raw = config::NodeNoise::default();
    if !enable {
        // default config has noise disabled
        return (cfg_str, cfg_raw, None);
    }

    cfg_str += "enable = true\n";
    cfg_raw.enable = true;

    let (private, public) = gen_keypair();
    cfg_str += format!("private_key = \"{private}\"\n").as_str();
    cfg_str += format!(
        "hub_public_key = \"{}\"\n",
        hub_public_key.expect("hub public key must be set")
    )
    .as_str();
    cfg_raw.private_key = private;
    cfg_raw.hub_public_key = hub_public_key.unwrap();

    if let Some(preshared) = preshared_key {
        cfg_str += format!("preshared_key = \"{preshared}\"\n").as_str();
        cfg_raw.preshared_key = preshared;
    }

    (cfg_str, cfg_raw, Some(public))
}
