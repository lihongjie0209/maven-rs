use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found: {0}")]
    NotFound(String),

    #[error("repository not found: '{0}'")]
    RepoNotFound(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("quota exceeded: used {used} bytes, limit {limit} bytes")]
    QuotaExceeded { used: u64, limit: u64 },

    #[error("storage: {0}")]
    Storage(#[from] opendal::Error),

    #[error("internal: {0}")]
    Internal(#[from] anyhow::Error),
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        tracing::warn!(error = %self);
        match &self {
            Error::Unauthorized => {
                let mut res = (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
                res.headers_mut().insert(
                    header::WWW_AUTHENTICATE,
                    HeaderValue::from_static("Basic realm=\"maven-rs\""),
                );
                res
            }
            Error::Forbidden(_) => (StatusCode::FORBIDDEN, self.to_string()).into_response(),
            Error::Conflict(_) => (StatusCode::CONFLICT, self.to_string()).into_response(),
            Error::QuotaExceeded { .. } => {
                (StatusCode::INSUFFICIENT_STORAGE, self.to_string()).into_response()
            }
            Error::NotFound(_) | Error::RepoNotFound(_) => {
                (StatusCode::NOT_FOUND, self.to_string()).into_response()
            }
            Error::Storage(e) if e.kind() == opendal::ErrorKind::NotFound => {
                (StatusCode::NOT_FOUND, self.to_string()).into_response()
            }
            _ => (StatusCode::INTERNAL_SERVER_ERROR, self.to_string()).into_response(),
        }
    }
}
