use actix_web::{Error, HttpRequest, HttpResponse, Responder, Result, get, rt, web};
use tokio::sync::broadcast::{Sender, error::RecvError};

use secmon::models::packet::ExecPayload;
use secmon_utils::client as client_utils;

use crate::error::internal_server_error;
use crate::models::BodyNodeUpdate;

pub async fn ws_subscribe(
    req: HttpRequest,
    stream: web::Payload,
    upd_s_d: web::Data<Sender<BodyNodeUpdate>>,
) -> Result<HttpResponse, Error> {
    let (res, mut session, _) = actix_ws::handle(&req, stream)?;

    let mut upd_r = upd_s_d.subscribe();

    rt::spawn(async move {
        loop {
            match upd_r.recv().await {
                Ok(update) => {
                    let json_body = serde_json::json!(update).to_string();
                    match session.text(json_body).await {
                        Ok(..) => {}     // all good, keep going
                        Err(_) => break, // connection closed, break
                    };
                }
                Err(RecvError::Lagged(_)) => {} // ignore; just keep receiving
                Err(RecvError::Closed) => {
                    panic!("node update producer closed; this should not happen")
                }
            }
        }
    });

    Ok(res)
}

#[get("/")]
pub async fn list_all_nodes() -> Result<impl Responder> {
    let socket = client_utils::ClientSocket::new().map_err(internal_server_error)?;
    let nodes = socket.list_nodes(None).map_err(internal_server_error)?;
    Ok(HttpResponse::Ok().json(nodes))
}

#[get("/{query}")]
pub async fn list_nodes(path: web::Path<String>) -> Result<impl Responder> {
    let socket = client_utils::ClientSocket::new().map_err(internal_server_error)?;
    let node_query = path.into_inner();
    let nodes = socket
        .list_nodes(Some(node_query.clone()))
        .map_err(internal_server_error)?;
    Ok(HttpResponse::Ok().json(nodes))
}

pub async fn ws_execute(
    req: HttpRequest,
    path: web::Path<(u32, String)>,
    stream: web::Payload,
) -> Result<HttpResponse, Error> {
    let (res, mut session, _) = actix_ws::handle(&req, stream)?;

    let socket = client_utils::ClientSocket::new().map_err(internal_server_error)?;
    let (node_serial, command_label) = path.into_inner();
    let rx = socket
        .execute(node_serial, ExecPayload::Label(command_label))
        .map_err(internal_server_error)?;

    rt::spawn(async move {
        while let Ok(resp) = rx.recv() {
            let json_body = match resp {
                Ok((status, payload)) => {
                    serde_json::json!({ "status": status, "payload": payload }).to_string()
                }
                Err(error) => serde_json::json!({ "error": error.to_string() }).to_string(),
            };
            match session.text(json_body).await {
                Ok(..) => {}     // all good, keep going
                Err(_) => break, // connection closed, break
            };
        }
    });

    Ok(res)
}
