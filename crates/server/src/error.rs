use axum::{Json, http::StatusCode, response::{IntoResponse, Response}};
use serde_json::json;

#[derive(Debug)]
pub struct AppError {
    pub status: StatusCode,
    pub message: String,
    /// 서버 쪽 까닭(경로, SQL). 밖에는 알리지 않고, 이 오류로 요청이 끝날 때 기록에만 남긴다
    detail: Option<String>,
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self { status, message: message.into(), detail: None }
    }
    pub fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    pub fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "로그인이 필요합니다")
    }
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, message)
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, message)
    }
    fn internal(err: impl std::fmt::Display) -> Self {
        // 안쪽 사정(경로, SQL)은 밖에 알리지 않는다. 기록은 이 오류가 답이 될 때 남긴다
        // (읽을 수 없는 파일을 건너뛰는 것처럼 오류를 받아서 넘기는 곳에서는 남기지 않는다)
        Self { detail: Some(err.to_string()), ..Self::new(StatusCode::INTERNAL_SERVER_ERROR, "처리 중 오류가 났습니다") }
    }

    /// 서버 쪽 까닭이 있으면 기록에 남긴다. 요청의 답이 되지 않는 곳(뒤에서 도는 일)에서 부른다
    pub fn report(&self, during: &str) {
        if let Some(detail) = &self.detail {
            tracing::error!("처리 중 오류({during}): {detail}");
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        self.report("요청");
        (self.status, [("cache-control", "no-store")], Json(json!({ "error": self.message }))).into_response()
    }
}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        Self::internal(err)
    }
}
impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        Self::internal(err)
    }
}
impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        Self::internal(err)
    }
}
impl From<anyhow::Error> for AppError {
    fn from(err: anyhow::Error) -> Self {
        Self::internal(format!("{err:#}"))
    }
}
