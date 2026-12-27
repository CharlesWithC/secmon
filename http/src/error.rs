use actix_web::{Error, HttpResponse, error::InternalError};

pub trait Cause: std::fmt::Debug + std::fmt::Display + 'static {}
impl<T: std::fmt::Debug + std::fmt::Display + 'static> Cause for T {}

pub fn build_error<T: Cause>(error: T, mut builder: actix_web::HttpResponseBuilder) -> Error {
    let res = builder.json(serde_json::json!({ "error": error.to_string() }));
    InternalError::from_response(error, res).into()
}

pub fn internal_server_error<T: Cause>(error: T) -> Error {
    build_error(error, HttpResponse::InternalServerError())
}
