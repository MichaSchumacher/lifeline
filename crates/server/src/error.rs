use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::json;

#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub message: String,
}

pub type ApiResult<T> = Result<T, AppError>;

impl AppError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, msg)
    }
    pub fn unauthorized(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, msg)
    }
    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "Keine Berechtigung")
    }
    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "Nicht gefunden")
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        match &err {
            sqlx::Error::RowNotFound => Self::not_found(),
            sqlx::Error::Database(db) if db.code().as_deref() == Some("23505") => {
                Self::new(StatusCode::CONFLICT, "Eintrag existiert bereits")
            }
            sqlx::Error::Database(db) if db.code().as_deref() == Some("23503") => {
                Self::bad_request("Verknüpfter Eintrag existiert nicht")
            }
            _ => {
                tracing::error!("Datenbankfehler: {err}");
                Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Interner Fehler")
            }
        }
    }
}

impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        tracing::error!("Interner Fehler: {err:#}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Interner Fehler")
    }
}
