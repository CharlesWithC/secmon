use anyhow::Result;
use colored::Colorize;
use std::sync::OnceLock;

pub static FAULT_CONFIG: OnceLock<FaultConfig> = OnceLock::new();

/// Fault configuration for `fault-injection` feature.
#[derive(Default)]
pub struct FaultConfig {
    /// Delays response to `Request::NodeState` by the given duration (in seconds).
    pub node_state_delay: Option<u64>,
    /// If `true`, hangs node indefinitely after completing handshake with hub.
    pub node_stall: Option<bool>,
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

    parse_one!("FAULT_NODE_STATE_DELAY", node_state_delay);
    parse_one!("FAULT_NODE_STALL", node_stall);

    assert!(
        FAULT_CONFIG.set(fault_config).is_ok(),
        "should be able to set fault config"
    );

    Ok(())
}
