//! OpenAI-shaped error envelope used for every 4xx/5xx on `/v1/*` and `/api/*`.
use axum::body::to_bytes;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::{IntoResponses, ToSchema};

use crate::documents::JobError;
use crate::engine::SynthError;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }

    /// 400 `engine_disabled`: the voice's engine is turned off.
    pub fn engine_disabled(display: &str) -> Self {
        SynthError::EngineDisabled(crate::engines::turned_off(display)).into()
    }

    pub fn bad_gateway(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, "bad_gateway", message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    /// A framework rejection (extractor error, 404/405/413, ...) with its status and text.
    pub fn rejection(status: StatusCode, mut message: String) -> Self {
        if status == StatusCode::PAYLOAD_TOO_LARGE {
            message = "the request body is too large".into(); // axum says "length limit exceeded"
        } else if message.is_empty() {
            message = status.canonical_reason().unwrap_or("error").to_string();
        }
        let code = match status {
            StatusCode::NOT_FOUND => "not_found",
            StatusCode::METHOD_NOT_ALLOWED => "method_not_allowed",
            StatusCode::PAYLOAD_TOO_LARGE => "payload_too_large",
            StatusCode::RANGE_NOT_SATISFIABLE => "range_not_satisfiable",
            s if s.is_server_error() => "internal_error",
            _ => "invalid_request",
        };
        Self::new(status, code, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let kind = if self.status.is_server_error() {
            "server_error"
        } else {
            "invalid_request_error"
        };
        let error = ErrorDetail {
            message: self.message,
            kind,
            code: self.code,
        };
        (self.status, axum::Json(ErrorBody { error })).into_response()
    }
}

/// OpenAI-shaped error envelope, used by every 4xx/5xx on `/v1/*` and `/api/*` — including
/// framework rejections: malformed JSON (400/415/422), unknown routes (404), wrong methods (405)
/// and oversized bodies (413).
#[derive(Serialize, ToSchema)]
#[schema(as = Error, example = json!({"error": {
    "message": "unknown voice 'X9'", "type": "invalid_request_error", "code": "unknown_voice"
}}))]
pub struct ErrorBody {
    pub error: ErrorDetail,
}

#[derive(Serialize, ToSchema)]
pub struct ErrorDetail {
    /// Human-readable message.
    pub message: String,
    /// `server_error` for 5xx, else `invalid_request_error`.
    #[serde(rename = "type")]
    #[schema(example = "invalid_request_error")]
    pub kind: &'static str,
    /// Machine-readable code: `invalid_request`, `unknown_voice`, `engine_disabled`, `forbidden`, `not_found`,
    /// `method_not_allowed`, `conflict`, `payload_too_large`, `range_not_satisfiable`,
    /// `unsupported`, `model_loading`, `model_lost`, `cancelled`, `bad_gateway`, `timeout`,
    /// `inference_error` or `internal_error`.
    #[schema(example = "unknown_voice")]
    pub code: &'static str,
}

// Reusable error responses for `#[utoipa::path(responses(...))]`; all carry `ErrorBody`.

/// Invalid request or action not allowed in the current state (`invalid_request`,
/// `unknown_voice`); also malformed JSON/multipart bodies.
#[derive(IntoResponses)]
#[response(status = 400)]
pub struct BadRequest(pub ErrorBody);

/// Job, chunk or file not found (`not_found`).
#[derive(IntoResponses)]
#[response(status = 404, example = json!({"error": {
    "message": "job or chunk not found", "type": "invalid_request_error", "code": "not_found"
}}))]
pub struct NotFound(pub ErrorBody);

/// The body is JSON but its fields are the wrong type (framework rejection).
#[derive(IntoResponses)]
#[response(status = 422)]
pub struct Unprocessable(pub ErrorBody);

/// The name is taken: by a voice, a custom style or another engine's voice (`conflict`).
#[derive(IntoResponses)]
#[response(status = 409)]
pub struct Conflict(pub ErrorBody);

/// The engine does not support this operation (`unsupported`).
#[derive(IntoResponses)]
#[response(status = 501)]
pub struct NotImplemented(pub ErrorBody);

/// Body exceeds the route's limit (`payload_too_large`).
#[derive(IntoResponses)]
#[response(status = 413)]
pub struct PayloadTooLarge(pub ErrorBody);

/// Invalid `Range` header (`range_not_satisfiable`).
#[derive(IntoResponses)]
#[response(status = 416)]
pub struct RangeNotSatisfiable(pub ErrorBody);

/// Internal error (`internal_error`, `inference_error`).
#[derive(IntoResponses)]
#[response(status = 500, example = json!({"error": {
    "message": "mp3 encoding failed: ...", "type": "server_error", "code": "inference_error"
}}))]
pub struct ServerError(pub ErrorBody);

/// Engine not ready yet (`model_loading`), its model was lost (`model_lost`) or the request
/// was cancelled (`cancelled`).
#[derive(IntoResponses)]
#[response(status = 503, example = json!({"error": {
    "message": "model is still loading", "type": "server_error", "code": "model_loading"
}}))]
pub struct Unavailable(pub ErrorBody);

impl From<SynthError> for ApiError {
    fn from(e: SynthError) -> Self {
        let (status, code) = match &e {
            SynthError::UnknownVoice(_) => (StatusCode::BAD_REQUEST, "unknown_voice"),
            SynthError::EngineDisabled(_) => (StatusCode::BAD_REQUEST, "engine_disabled"),
            SynthError::InvalidInput(_) => (StatusCode::BAD_REQUEST, "invalid_request"),
            SynthError::NotReady => (StatusCode::SERVICE_UNAVAILABLE, "model_loading"),
            SynthError::Cancelled => (StatusCode::SERVICE_UNAVAILABLE, "cancelled"),
            SynthError::Timeout => (StatusCode::GATEWAY_TIMEOUT, "timeout"),
            SynthError::ModelLost(_) => (StatusCode::SERVICE_UNAVAILABLE, "model_lost"),
            SynthError::Unsupported => (StatusCode::NOT_IMPLEMENTED, "unsupported"),
            SynthError::Backend(_) => (StatusCode::INTERNAL_SERVER_ERROR, "inference_error"),
        };
        Self::new(status, code, e.to_string())
    }
}

/// A `spawn_blocking` task panicked.
impl From<tokio::task::JoinError> for ApiError {
    fn from(e: tokio::task::JoinError) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            e.to_string(),
        )
    }
}

impl From<JobError> for ApiError {
    fn from(e: JobError) -> Self {
        match e {
            JobError::NotFound | JobError::FileNotFound(_) => Self::not_found(e.to_string()),
            JobError::Invalid(m) => Self::bad_request(m),
            JobError::EngineDisabled(m) => SynthError::EngineDisabled(m).into(),
            JobError::Internal(e) => {
                tracing::error!("job error: {e:#}");
                // The root cause only: outer contexts carry server paths (they stay in the log).
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    e.root_cause().to_string(),
                )
            }
        }
    }
}

/// Middleware: rewrite any non-JSON error response (axum extractor rejections for malformed
/// JSON/multipart/path, 405, 413 body limit, ...) into the envelope, keeping status + message.
pub async fn envelope(res: Response) -> Response {
    let status = res.status();
    let is_json = res
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/json"));
    if !(status.is_client_error() || status.is_server_error()) || is_json {
        return res;
    }
    let body = to_bytes(res.into_body(), 64 * 1024)
        .await
        .unwrap_or_default();
    ApiError::rejection(status, String::from_utf8_lossy(&body).trim().to_string()).into_response()
}
