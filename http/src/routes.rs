use actix_web::{HttpResponse, Responder, get, web};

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

#[get("/")]
pub async fn get_list() -> impl Responder {
    let socket = try_or_bail!(client_utils::ClientSocket::new());
    let nodes = try_or_bail!(socket.list_nodes(None));
    HttpResponse::Ok().json(nodes)
}

#[get("/{nodes}")]
pub async fn get_nodes(path: web::Path<String>) -> impl Responder {
    let socket = try_or_bail!(client_utils::ClientSocket::new());
    let node_query = path.into_inner();
    let node = try_or_bail!(socket.list_nodes(Some(node_query.clone())));
    HttpResponse::Ok().json(node)
}
