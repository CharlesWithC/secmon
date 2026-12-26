use rand::distr::{Alphanumeric, SampleString};

use secmon::config;
use secmon::crypto::Key;
use secmon::utils::{gen_keypair, gen_psk};

/// Helper function to generate a random 8-character string for node hostname.
pub fn random_hostname() -> String {
    Alphanumeric.sample_string(&mut rand::rng(), 8)
}

/// Helper function to merge hub and node config.
pub fn merge(config_hub: config::HubConfig, config_node: config::NodeConfig) -> config::Config {
    config::Config {
        hub: config_hub,
        node: config_node,
        ..Default::default()
    }
}

/// Generates and returns a pair of config for hub and multiple nodes.
///
/// Note: If `enable_node_whitelist = false` and `num_nodes > 1`, then node keys are reused to improve performance.
/// (Keys should not be reused in production, but tests don't benefit from random keys.)
pub fn pair(
    num_nodes: usize,
    enable_noise: bool,
    enable_noise_psk: bool,
    enable_node_whitelist: bool,
) -> (config::HubConfig, Vec<config::NodeConfig>) {
    let port = portpicker::pick_unused_port().expect("no ports free");

    let mut hub_public_key: Option<Key> = None;
    let mut preshared_key: Option<Key> = None;
    let mut cfg_hub = config::HubConfig {
        bind_port: port,
        ..Default::default()
    };
    if enable_noise {
        let (noise_raw, public_key) = hub_noise(enable_noise, enable_noise_psk);
        hub_public_key = public_key;
        preshared_key = Some(noise_raw.preshared_key);
        cfg_hub.noise = noise_raw;
    }
    if enable_node_whitelist {
        cfg_hub.noise.use_whitelist = true;
    }

    let mut cfg_nodes = Vec::<config::NodeConfig>::new();
    for idx in 0..num_nodes {
        let hostname = random_hostname();

        let mut node_public_key: Option<Key> = None;
        let mut cfg_node = config::NodeConfig {
            hub_port: port,
            hostname: hostname.clone(),
            ..Default::default()
        };
        if enable_noise {
            if !enable_node_whitelist && idx >= 1 {
                // reuse node keys when whitelist is disabled
                cfg_node.noise = cfg_nodes.first().cloned().unwrap().noise;
            } else {
                let (noise_raw, public_key) =
                    node_noise(enable_noise, hub_public_key, preshared_key);
                node_public_key = public_key;
                cfg_node.noise = noise_raw;
            }
        }

        if enable_node_whitelist {
            cfg_hub
                .noise
                .node_whitelist
                .insert(node_public_key.unwrap(), hostname.clone());
        }

        cfg_nodes.push(cfg_node);
    }

    (cfg_hub, cfg_nodes)
}

/// Generates and returns (config, public key) for `hub.noise`.
///
/// If `enabled=false`, then noise is disabled and no keys are set.
///
/// If `psk=false`, then preshared key is not set.
pub fn hub_noise(enable: bool, enabled_psk: bool) -> (config::HubNoise, Option<Key>) {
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

/// Generates and returns (config, public key) for `node.noise`.
///
/// If `enabled=false`, then noise is disabled and no keys are set.
///
/// If `enable=true`, then `hub_public_key` must be set.
///
/// `preshared_key` is optional and depends on hub config.
pub fn node_noise(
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
