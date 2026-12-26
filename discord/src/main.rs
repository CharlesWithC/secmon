use anyhow::Result;
use std::env;
use std::process;
use std::thread;
use std::time::Duration;

use secmon::GENERIC_OPTIONS;
use secmon::config::get_config;
use secmon::utils::{init_from_generic_args, sanitize_generic_args};
use secmon_utils::client as client_utils;

mod config;
mod models;
mod parser;
use models::{Embed, Webhook};

use crate::config::{CONFIG, DiscordConfig};
use crate::models::EmbedField;

const USAGE: &str = const_format::formatcp!(
    "Usage:
  secmon-dc                         launch discord integration
  secmon-dc test                    send a test webhook
  secmon-dc help                    show this help message

Options:
  {GENERIC_OPTIONS}"
);

fn send_webhook(uri: &String, body: &Webhook) {
    let result = ureq::post(uri).send_json(body);
    match result {
        Ok(_) => {}
        Err(e) => eprintln!("Failed to send webhook: {e}"),
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let sanitized_args = sanitize_generic_args(&args);
    if sanitized_args.len() == 2 && sanitized_args[1] == "help" {
        println!("{USAGE}");
        process::exit(0);
    } else if sanitized_args.len() != 1 && sanitized_args[1] != "test" {
        eprintln!("Unrecognized command: {}\n\n{USAGE}", sanitized_args[1]);
        process::exit(1);
    }

    init_from_generic_args(&args, &CONFIG).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1);
    });
    let DiscordConfig {
        webhook,
        message: content,
    } = get_config!(discord);

    if sanitized_args.len() == 2 && sanitized_args[1] == "test" {
        let body = Webhook {
            content: content.clone(),
            embeds: vec![Embed {
                title: "Test Webhook".to_owned(),
                description: "This is a test webhook.".to_owned(),
                fields: Vec::<EmbedField>::new(),
            }],
        };
        send_webhook(webhook, &body);
        process::exit(0);
    }

    let mut last_error = String::new();
    let mut reconnect_wait = Duration::from_millis(1);
    loop {
        let Err(e) = |reconnect_wait: &mut Duration| -> Result<!> {
            let req_socket = client_utils::ClientSocket::new()?;
            let sub_socket = client_utils::ClientSocket::new()?;
            let rx = sub_socket.subscribe()?;
            *reconnect_wait = Duration::from_millis(1);
            loop {
                let (serial, data) = rx.recv()?;
                let nodes = req_socket.list_nodes(Some(serial.to_string()))?;
                match nodes.iter().find(|node| node.serial == serial) {
                    None => eprintln!("Unable to identify node by serial {serial}"),
                    Some(node) => {
                        if let Some(embed) = parser::parse_node_update(node, &data) {
                            send_webhook(
                                webhook,
                                &Webhook {
                                    content: content.clone(),
                                    embeds: vec![embed],
                                },
                            );
                        }
                    }
                };
            }
        }(&mut reconnect_wait);

        let e_str = format!("{e}");
        if last_error != e_str {
            eprintln!("Unable to connect to hub daemon: {e_str}");
            last_error = e_str;
        }

        thread::sleep(reconnect_wait);
        reconnect_wait = (2 * reconnect_wait).min(Duration::from_millis(100));
    }
}
