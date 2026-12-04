use anyhow::Result;
use chrono_tz::Tz;
use frankenstein::client_ureq::Bot;
use frankenstein::input_file::InputFile;
use frankenstein::methods::{GetUpdatesParams, SendDocumentParams, SendMessageParams};
use frankenstein::types::AllowedUpdate;
use frankenstein::updates::UpdateContent;
use frankenstein::ureq;
use frankenstein::{ParseMode, TelegramApi};
use std::env;
use std::path::PathBuf;
use std::process;
use std::thread;
use std::time::Duration;

use secmon::GENERIC_OPTIONS;
use secmon::config::get_config;
use secmon::models::hub::{ClientCommand, ClientResponse};
use secmon::utils::{init_from_generic_args, sanitize_generic_args, sort_nodes};
use secmon_utils::client as client_utils;

mod config;
mod parser;
use crate::config::{CONFIG, TelegramConfig, TelegramFeature};

const USAGE: &str = const_format::formatcp!(
    "Usage:
  secmon-tg                         launch telegram bot
  secmon-tg help                    show this help message

  Unlike core cli client, remote command execution here does not stream result,
  and so the bot may appear to stall when remotely executing a slow command.

Options:
  {GENERIC_OPTIONS}"
);

/// Returns a `Bot` with static lifetime.
fn build_bot() -> &'static Bot {
    let mut config_builder = ureq::config::Config::builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(500)));
    if get_config!(telegram).ipv4_only {
        println!("[NOTE] IPV4ONLY is enabled");
        config_builder = config_builder.ip_family(ureq::config::IpFamily::Ipv4Only)
    }
    let agent = ureq::Agent::new_with_config(config_builder.build());

    let token = get_config!(telegram).token.clone();

    let bot = Bot::builder()
        .api_url(format!("{}{token}", frankenstein::BASE_API_URL))
        .request_agent(agent)
        .build();

    Box::leak(Box::<Bot>::new(bot))
}

/// Thread to subscribe to hub for node updates, and send update to telegram user.
fn thread_node_update(send_message: &impl Fn(Option<String>)) -> Result<()> {
    let req_socket = client_utils::ClientSocket::new()?;
    let sub_socket = client_utils::ClientSocket::new()?;
    let rx = sub_socket.request(ClientCommand::Subscribe)?;
    loop {
        let resp = rx.recv()?;
        match resp {
            ClientResponse::NodeUpdate {
                node_serial: serial,
                data,
            } => {
                let nodes = req_socket.find_nodes(serial.to_string())?;
                match nodes.iter().find(|node| node.serial == serial) {
                    None => eprintln!("Unable to identify node by serial {serial}"),
                    Some(node) => {
                        send_message(parser::parse_node_update(node, &data));
                    }
                };
            }
            _ => eprintln!("Hub sent a response that is not NodeUpdate"), // should not happen
        }
    }
}

/// Handles a message from the telegram user.
fn handle_message(
    socket: &client_utils::ClientSocket,
    enable_exec: bool,
    tz: &Tz,
    send_message: &impl Fn(Option<String>),
    send_document: &impl Fn(Option<String>, PathBuf),
    message: String,
) -> Result<()> {
    match message.split_whitespace().collect::<Vec<_>>().as_slice() {
        // note: label may be empty; that indicates listing nodes
        [query @ ("list" | "-" | _), label @ ..] => {
            let mut nodes = match *query {
                "list" | "-" => socket.list_nodes()?,
                query => socket.find_nodes((*query).to_owned())?,
            };
            if nodes.is_empty() {
                if query == &"-" {
                    send_message(Some("No node is connected to hub".to_owned()));
                } else {
                    send_message(Some(format!("No node can be identified by {query:?}")));
                }
            }
            sort_nodes(&mut nodes, get_config!(client));

            if label.is_empty() {
                send_message(parser::parse_node_list(tz, &nodes));
            } else {
                if !enable_exec {
                    send_message(Some("Remote command execution is not enabled".to_owned()));
                    return Ok(());
                }

                let command_label = label.join(" ");
                if !get_config!(telegram)
                    .command_allowlist
                    .contains(&command_label)
                {
                    send_message(Some(format!("{command_label:?} is not an allowed command")));
                    return Ok(());
                }

                for node in nodes.into_iter().filter(|node| node.connected) {
                    let result =
                        socket.execute_blocking(node.serial, command_label.clone(), None)?;

                    // note: `_tempdir` is dropped automatically when it's out of scope
                    let (content, _tempdir, file) = parser::parse_result(&node, &result)?;
                    match file {
                        None => send_message(Some(content)),
                        Some(file) => send_document(Some(content), file),
                    }
                }
            }
        }
        _ => {
            send_message(Some(format!("Unknown command: <code>{message}</code>")));
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let sanitized_args = sanitize_generic_args(&args);
    if sanitized_args.len() == 2 && sanitized_args[1] == "help" {
        println!("{USAGE}");
        process::exit(0);
    } else if sanitized_args.len() != 1 {
        eprintln!("Unrecognized command: {}\n\n{USAGE}", sanitized_args[1]);
        process::exit(1);
    }

    init_from_generic_args(&args, &CONFIG).unwrap_or_else(|e| {
        eprintln!("{e}");
        process::exit(1);
    });

    let TelegramConfig {
        timezone: tz,
        user_id: owner_id,
        features,
        ..
    } = get_config!(telegram);
    let bot = build_bot();

    // helper function to send message with `user_id` copied inside
    // note: if text is `None`, then return directly
    let bot_clone = bot.clone();
    let send_message = move |text: Option<String>| match text {
        None => (),
        Some(text) => {
            let params = SendMessageParams::builder()
                .chat_id(*owner_id as i64)
                .text(text)
                .parse_mode(ParseMode::Html)
                .build();
            let result = bot_clone.send_message(&params);
            if let Err(e) = result {
                println!("Failed to send message: {e}");
            }
        }
    };
    // helper function to send file with `user_id` copied inside
    // note: text refers to caption in message
    let bot_clone = bot.clone();
    let send_document = move |text: Option<String>, path: PathBuf| {
        let params = SendDocumentParams::builder()
            .chat_id(*owner_id as i64)
            .maybe_caption(text)
            .parse_mode(ParseMode::Html)
            .document(InputFile::from(path))
            .build();
        let result = bot_clone.send_document(&params);
        if let Err(e) = result {
            println!("Failed to send document: {e}");
        }
    };

    // thread to handle node updates
    if features.iter().any(|s| matches!(s, TelegramFeature::Upd)) {
        let send_message = send_message.clone();
        thread::spawn(move || {
            // note: this thread does not terminate until main program is terminated
            let mut last_error = String::from("");
            loop {
                let result = thread_node_update(&send_message);
                if let Err(e) = result {
                    let e_str = format!("{e}");
                    if last_error != e_str {
                        // only log error if not the same error
                        eprintln!("{e_str}");
                        last_error = e_str;
                    }
                }

                // retry every 100ms
                thread::sleep(Duration::from_millis(100));
            }
        });
    }

    let mut offset = 0;
    loop {
        let update_params = GetUpdatesParams::builder()
            .allowed_updates(vec![AllowedUpdate::Message])
            .offset(offset as i64 + 1)
            .build();
        let result = bot.get_updates(&update_params);

        match result {
            Ok(resp) => {
                if !resp.ok {
                    eprintln!(
                        "Failed to get updates: {}",
                        resp.description.unwrap_or("Unknown error".to_owned())
                    );
                    thread::sleep(Duration::from_secs(5));
                } else {
                    // connect to socket only when necessary
                    let Ok(socket) = client_utils::ClientSocket::new().map_err(|e| {
                        eprintln!("Unable to connect to hub daemon: {e}");
                    }) else {
                        // note: we do not update `offset`, so we would still get the old updates
                        thread::sleep(Duration::from_secs(5));
                        continue;
                    };

                    for update in resp.result {
                        offset = update.update_id;
                        match update.content {
                            UpdateContent::Message(message) => {
                                let (user_id, username) = message
                                    .from
                                    .map(|user| (user.id, user.username.unwrap_or(String::new())))
                                    .unwrap_or((0, String::new()));
                                if user_id != *owner_id {
                                    println!("Ignored message from {username} ({user_id})");
                                    continue;
                                }

                                if let Some(message) = message.text
                                    && let Err(e) = handle_message(
                                        &socket,
                                        features.iter().any(|s| matches!(s, TelegramFeature::Exec)),
                                        tz,
                                        &send_message,
                                        &send_document,
                                        message,
                                    )
                                {
                                    send_message(Some(format!("Error: {e}")));
                                }
                            }
                            _ => {
                                eprintln!(
                                    "Received invalid update content; This should not happen"
                                );
                            }
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("Failed to get updates: {e}");
                thread::sleep(Duration::from_secs(5));
            }
        }
    }
}
