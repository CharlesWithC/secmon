use anyhow::Result;
use colored::Colorize;
use std::sync::OnceLock;

pub static FAULT_CONFIG: OnceLock<FaultConfig> = OnceLock::new();

/// Fault configuration for `fault-injection` feature.
#[derive(Default)]
pub struct FaultConfig {
    /// Makes node send `0x7FFF` bytes of `0u8` every `TCP_KEEPALIVE_INTERVAL * 2` after establishing TCP connection with hub.
    pub node_stall: Option<bool>,
    /// Hangs node indefinitely immediately after completing protocol handshake with hub.
    pub node_silence: Option<bool>,
    /// Delays response to `Request::NodeState` by the given duration (in seconds).
    pub node_state_delay: Option<u64>,
}

/// Macro for getting fault config.
#[doc(hidden)]
#[macro_export]
macro_rules! __get_fault_config {
    ( $field: ident ) => {
        &$crate::fault::FAULT_CONFIG
            .get()
            .expect("unable to read global fault configuration")
            .$field
    };
}
pub use crate::__get_fault_config as get_fault_config;

/// Parses fault configuration and sets `FAULT_CONFIG`.
///
/// Additionally, for each configuration attribute, prints its value with two-space indent.
pub fn parse_fault_config() -> Result<()> {
    let mut fault_config = FaultConfig::default();

    macro_rules! parse_one {
        ($env:literal, $field:ident) => {
            fault_config.$field = secmon::utils::get_env_var(&$env, None)?;
            match fault_config.$field {
                Some(value) => println!("  {}", format!("{} = {:?}", $env, value).yellow().bold()),
                None => println!("  {}", format!("{} is not set", $env).yellow().bold()),
            }
        };
    }

    parse_one!("FAULT_NODE_STALL", node_stall);
    parse_one!("FAULT_NODE_SILENCE", node_silence);
    parse_one!("FAULT_NODE_STATE_DELAY", node_state_delay);

    assert!(
        FAULT_CONFIG.set(fault_config).is_ok(),
        "should be able to set fault config"
    );

    Ok(())
}
