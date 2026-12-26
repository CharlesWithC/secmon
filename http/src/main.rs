use actix_web::{App, HttpServer, web};
use anyhow::Result;
use std::env;
use std::process;
use std::thread;
use std::time::Duration;
use tokio::sync::broadcast;

use secmon::GENERIC_OPTIONS;
use secmon::config::get_config;
use secmon::utils::{init_from_generic_args, sanitize_generic_args};
use secmon_utils::client as client_utils;

mod error;
mod models;
mod routes;
use crate::models::BodyNodeUpdate;
use secmon_http::config::{CONFIG, HttpConfig};

const USAGE: &str = const_format::formatcp!(
    "Usage:
  secmon-http                       launch http server
  secmon-http help                  show this help message

Options:
  {GENERIC_OPTIONS}"
);

#[actix_web::main]
async fn main() -> std::io::Result<()> {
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
    let HttpConfig {
        bind_ip: ip,
        bind_port: port,
    } = get_config!(http);

    let (upd_s, _) = broadcast::channel::<BodyNodeUpdate>(32);
    let upd_s_t = upd_s.clone();
    thread::spawn(move || {
        let mut last_error = String::new();
        let mut reconnect_wait = Duration::from_millis(1);
        loop {
            let upd_s = upd_s_t.clone();
            let Err(e) = move |reconnect_wait: &mut Duration| -> Result<!> {
                let sub_socket = client_utils::ClientSocket::new()?;
                let rx = sub_socket.subscribe()?;
                *reconnect_wait = Duration::from_millis(1);
                loop {
                    let (node_serial, data) = rx.recv()?;
                    let _ = upd_s.send(BodyNodeUpdate { node_serial, data });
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
    });

    println!("Listening on {ip}:{port} for http requests");

    let upd_s_d = web::Data::new(upd_s);
    HttpServer::new(move || {
        App::new()
            .app_data(web::Data::clone(&upd_s_d))
            .route("/subscribe", web::get().to(routes::ws_subscribe))
            .service(routes::list_all_nodes)
            .service(routes::list_nodes)
            .route("/{node}/execute/{label}", web::get().to(routes::ws_execute))
    })
    .bind((*ip, *port))?
    .run()
    .await
}
