use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// An answer that tells the caller what went wrong.
pub struct Failure(StatusCode, String);

pub fn refuse(status: StatusCode, message: impl Into<String>) -> Failure {
    Failure(status, message.into())
}

pub async fn wrong_method() -> Failure {
    refuse(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed.")
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl<E: Into<anyhow::Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        let error = error.into();
        tracing::error!("{error:#}");
        refuse(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
    }
}

/// Any site may read the answers, and nobody keeps them.
pub async fn open(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}
