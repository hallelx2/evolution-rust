use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use evolution_core::{CoreError, EngineError};
use serde::Serialize;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

#[derive(Serialize)]
struct ErrorBody {
    error: &'static str,
    message: String,
}

impl ApiError {
    pub fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: "missing or invalid bearer token".into(),
        }
    }

    pub fn forbidden() -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            code: "forbidden",
            message: "caller scope does not allow this resource".into(),
        }
    }

    pub fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code: "not_found",
            message: "resource not found".into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_request",
            message: message.into(),
        }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code: "conflict",
            message: message.into(),
        }
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            code: "engine_error",
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = Json(ErrorBody {
            error: self.code,
            message: self.message,
        });
        (self.status, body).into_response()
    }
}

impl From<CoreError> for ApiError {
    fn from(value: CoreError) -> Self {
        match value {
            CoreError::NotFound => Self::not_found(),
            CoreError::Forbidden => Self::forbidden(),
            CoreError::Unauthorized => Self::unauthorized(),
            CoreError::Conflict(message) => Self::conflict(message),
            CoreError::Invalid(message) => Self::bad_request(message),
            CoreError::Engine(err) => Self::from(err),
            CoreError::Database(_) | CoreError::Migrate(_) => {
                Self::internal("internal persistence error")
            }
        }
    }
}

impl From<EngineError> for ApiError {
    fn from(value: EngineError) -> Self {
        match value {
            EngineError::UnknownInstance(_) => Self::not_found(),
            EngineError::Invalid(message) => Self::bad_request(message),
            EngineError::Unsupported(_) => Self {
                status: StatusCode::NOT_IMPLEMENTED,
                code: "unsupported",
                message: value.to_string(),
            },
            EngineError::Http(_)
            | EngineError::Unconfirmed(_)
            | EngineError::Status { .. }
            | EngineError::Parse(_) => Self::bad_gateway(value.to_string()),
        }
    }
}

pub type ApiResult<T> = std::result::Result<T, ApiError>;
