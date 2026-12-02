use secmon::config;
use secmon::crypto::Key;
use secmon::utils::{gen_keypair, gen_psk};

/// Generates and returns merged config for hub and node.
pub fn config_full(
    node_hostname: &str,
    enable_noise: bool,
    enable_noise_psk: bool,
    enable_node_whitelist: bool,
) -> config::Config {
    let port = portpicker::pick_unused_port().expect("no ports free");

    let mut hub_public_key: Option<Key> = None;
    let mut preshared_key: Option<Key> = None;
    let mut cfg_hub = config::HubConfig {
        bind_port: port,
        ..Default::default()
    };
    if enable_noise {
        let (noise_raw, public_key) = config_hub_noise(enable_noise, enable_noise_psk);
        hub_public_key = public_key;
        preshared_key = Some(noise_raw.preshared_key);
        cfg_hub.noise = noise_raw;
    }

    let mut node_public_key: Option<Key> = None;
    let mut cfg_node = config::NodeConfig {
        hub_port: port,
        hostname: node_hostname.to_owned(),
        ..Default::default()
    };
    if enable_noise {
        let (noise_raw, public_key) =
            config_node_noise(enable_noise, hub_public_key, preshared_key);
        node_public_key = public_key;
        cfg_node.noise = noise_raw;
    }

    if enable_node_whitelist {
        cfg_hub =
            config_hub_node_whitelist(cfg_hub, node_hostname.to_owned(), node_public_key.unwrap());
    }

    config::Config {
        hub: cfg_hub,
        node: cfg_node,
        ..Default::default()
    }
}

/// Generates and returns (config, public key) for `hub.noise`.
///
/// If `enabled=false`, then noise is disabled and no keys are set.
///
/// If `psk=false`, then preshared key is not set.
pub fn config_hub_noise(enable: bool, enabled_psk: bool) -> (config::HubNoise, Option<Key>) {
    let mut cfg = config::HubNoise::default();
    if !enable {
        // default config has noise disabled
        return (cfg, None);
    }

    cfg.enable = true;

    let (private, public) = gen_keypair();
    cfg.private_key = private;

    if enabled_psk {
        let preshared = gen_psk();
        cfg.preshared_key = preshared;
    }

    (cfg, Some(public))
}

/// Returns updated hub config with `hub.noise.use_whitelist` and `hub.noise.node_whitelist` set.
///
/// Note: This only supports one node as we will only use one node in testing.
pub fn config_hub_node_whitelist(
    cfg: config::HubConfig,
    node_hostname: String,
    node_public_key: Key,
) -> config::HubConfig {
    let mut cfg = cfg;

    cfg.noise.use_whitelist = true;
    cfg.noise
        .node_whitelist
        .insert(node_public_key, node_hostname);

    cfg
}

/// Generates and returns (config, public key) for `node.noise`.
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
) -> (config::NodeNoise, Option<Key>) {
    let mut cfg = config::NodeNoise::default();
    if !enable {
        // default config has noise disabled
        return (cfg, None);
    }

    cfg.enable = true;

    let (private, public) = gen_keypair();
    cfg.private_key = private;
    cfg.hub_public_key = hub_public_key.unwrap();

    if let Some(preshared) = preshared_key {
        cfg.preshared_key = preshared;
    }

    (cfg, Some(public))
}
