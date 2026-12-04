use actix_web::{HttpRequest, HttpResponse, Responder, get, post, web};
use std::time::{Duration, SystemTime};

use secmon::models::packet::Request;
use secmon_utils::client as client_utils;

use crate::models::HttpError;

macro_rules! try_or_bail {
    ($result:expr) => {
        match $result {
            Ok(v) => v,
            Err(e) => {
                return HttpResponse::InternalServerError().json(HttpError {
                    error: e.to_string(),
                });
            }
        }
    };
}

macro_rules! bad_request {
    ( $err:expr ) => {
        return HttpResponse::BadRequest().json(HttpError {
            error: $err.to_owned(),
        });
    };
}

/// Helper function that returns whether a client-hub request would result in streamed response.
fn is_streaming_command(command: &Request) -> bool {
    // we don't use catch-all to ensure this method is updated when a new response is added
    match command {
        Request::Execute { stream: true, .. } => true,
        Request::Execute { stream: false, .. } | Request::NodeState => false,
    }
}

#[get("/list")]
pub async fn get_list() -> impl Responder {
    let socket = try_or_bail!(client_utils::ClientSocket::new());
    let nodes = try_or_bail!(socket.list_nodes());
    HttpResponse::Ok().json(nodes)
}

#[get("/{nodes}")]
pub async fn get_nodes(path: web::Path<String>) -> impl Responder {
    let socket = try_or_bail!(client_utils::ClientSocket::new());
    let node_query = path.into_inner();
    let node = try_or_bail!(socket.find_nodes(node_query.clone()));
    HttpResponse::Ok().json(node)
}

#[post("/{serial}/execute")]
pub async fn post_execute(
    request: HttpRequest,
    path: web::Path<String>,
    command: web::Json<Request>,
) -> impl Responder {
    if is_streaming_command(&command) {
        bad_request!("Streaming response is not supported.");
    }

    let mut expire_time: Option<SystemTime> = None;
    if let Some(expires_in_header) = request.headers().get("Expires-In") {
        match expires_in_header.to_str() {
            Ok(expires_in_str) => match expires_in_str.parse::<u64>() {
                Ok(expires_in_int) => {
                    expire_time = Some(SystemTime::now() + Duration::from_secs(expires_in_int));
                }
                Err(e) => {
                    bad_request!(format!("Unable to parse Expires-In header: {e}"));
                }
            },
            Err(e) => {
                bad_request!(format!("Unable to parse Expires-In header: {e}"));
            }
        }
    }

    let socket = try_or_bail!(client_utils::ClientSocket::new());
    let serial_str = path.into_inner();
    match serial_str.parse::<u32>() {
        Ok(serial) => {
            let resp = try_or_bail!(socket.request_blocking(
                secmon::models::hub::ClientCommand::RawCommand {
                    node_serial: serial,
                    command: command.to_owned(),
                    expire_time
                }
            ));
            HttpResponse::Ok().json(resp)
        }
        Err(_) => {
            bad_request!(format!("Invalid node serial: {serial_str}"));
        }
    }
}
