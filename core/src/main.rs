use anyhow::{Result, anyhow, bail};
use std::fs;

mod hub;
mod node;
use secmon::GENERIC_OPTIONS;
use secmon::config::{CONFIG, get_config};
use secmon::utils::{
    gen_keypair, gen_psk, get_socket_path, init_from_generic_args, sanitize_generic_args,
};

#[cfg(feature = "fault-injection")]
mod fault;

const USAGE: &str = const_format::formatcp!(
    "Usage:
  secmon hub                        launch hub daemon
  secmon node                       launch node daemon
  secmon help                       show this help message

Utility commands:
  secmon genkey <pair|psk>          generate keypair or preshared key
  secmon subscribe                  subscribe to node state atomic updates
  secmon <list|->                   print info of all nodes
  secmon <node>                     print info of one node
  secmon <node|-> <command-label>   execute a command on one node or all nodes
  secmon <group>                    print info of all nodes in group
  secmon <group> <command-label>    execute a command on all nodes in group

  <node> can be serial, address, hostname. \"-\" refers to all connected nodes.
  <group> takes precedence if individual <node> can be identified by group name.

Options:
  {GENERIC_OPTIONS}"
);

/// Handles simple commands that do not involve options.
///
/// Returns `Ok(true)` if command is handled, `Ok(false)` if command is not handled, and `Err` is an error occurred.
fn handle_simple_command(args: &[String]) -> Result<bool> {
    if args.len() == 1 {
        bail!("{USAGE}");
    }

    match args.get(1).unwrap().as_str() {
        "genkey" => {
            match args
                .get(2)
                .ok_or(anyhow!(
                    "Specify the type of key to generate: 'pair' or 'psk'."
                ))?
                .as_str()
            {
                "pair" => {
                    let (private, public) = gen_keypair();
                    println!("prv: {}", private);
                    println!("pub: {}", public);
                    Ok(true)
                }
                "psk" => {
                    let psk = gen_psk();
                    println!("psk: {}", psk);
                    Ok(true)
                }
                kt => {
                    bail!("{kt:?} is not a valid type of key. Choose from 'pair' or 'psk'.");
                }
            }
        }
        "help" => {
            println!("{USAGE}");
            Ok(true)
        }
        _ => Ok(false), // to be handled by `launch`
    }
}

/// Wrapped "real" main to return errors if any.
fn launch(args: &[String]) -> Result<()> {
    match args.get(1).unwrap().as_str() {
        "hub" => {
            let noise = &get_config!(hub).noise;
            if noise.enable && !noise.private_key.exists() {
                bail!("Invalid config: Noise protocol is enabled but `private_key` is not set");
            }

            let socket_path = get_socket_path();
            let lock_path = format!("{socket_path}.lock");
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(&lock_path)
                .map_err(|e| anyhow!("Unable to lock {lock_path}: {e}"))?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => {
                    bail!("Unable to lock {lock_path}: Socket is in use by another process");
                }
                Err(fs::TryLockError::Error(e)) => {
                    bail!("Unable to lock {lock_path}: {e}");
                }
            }
            if fs::exists(&socket_path)
                .map_err(|e| anyhow!("Unable to access {socket_path}: {e}"))?
            {
                fs::remove_file(&socket_path)
                    .map_err(|e| anyhow!("Unable to unlink {socket_path}: {e}"))?;
            }

            crate::hub::main_daemon(socket_path)?;
        }
        "node" => {
            let noise = &get_config!(node).noise;
            if noise.enable {
                if !noise.private_key.exists() {
                    bail!("Invalid config: Noise protocol is enabled but `private_key` is not set");
                }
                if !noise.hub_public_key.exists() {
                    bail!(
                        "Invalid config: Noise protocol is enabled but `hub_public_key` is not set"
                    );
                }
            }

            crate::node::main()?;
        }
        _ => {
            let command = args[1..].join(" ");

            let socket_path = get_socket_path();
            if !fs::exists(&socket_path)
                .map_err(|e| anyhow!("Unable to access {socket_path}: {e}"))?
            {
                bail!("{socket_path} does not exist, is hub daemon running?");
            }

            crate::hub::main_client(command, socket_path)?;
        }
    }

    Ok(())
}

/// Handle debug/testing features, specifically:
/// - Prints warnings that certain features are enabled.
/// - Parses and prints fault configuration if `fault-injection` is enabled.
#[cfg(any(feature = "frequent-keepalive", feature = "fault-injection"))]
fn handle_features() {
    use colored::Colorize;

    #[cfg(feature = "frequent-keepalive")]
    println!(
        "{}",
        "WARNING (frequent-keepalive): KEEPALIVE_INTERVAL for TCP and UNIX is reduced to 500ms"
            .yellow()
            .bold()
    );

    #[cfg(feature = "fault-injection")]
    {
        println!(
            "{}",
            "WARNING (fault-injection): Fault procedures may be injected; Unexpected behaviors may occur"
                .yellow()
                .bold()
        );
        println!("{}", "FAULT INJECTION CONFIGURATION:".yellow().bold());
        if let Err(e) = fault::parse_fault_config() {
            eprintln!("{e}");
            std::process::exit(1);
        };
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sanitized_args = sanitize_generic_args(&args);

    #[cfg(any(feature = "frequent-keepalive", feature = "fault-injection"))]
    handle_features();

    if args.len() < 2 {
        println!("{USAGE}");
        std::process::exit(1);
    }

    match handle_simple_command(&sanitized_args) {
        Ok(true) => {
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
        _ => {} // not a simple command! keep going!
    }

    if let Err(e) = init_from_generic_args(&args, &CONFIG) {
        eprintln!("{e}");
        std::process::exit(1);
    };

    if let Err(e) = launch(&sanitized_args) {
        eprintln!("{e}");
        std::process::exit(1);
    } else {
        std::process::exit(0);
    }
}
