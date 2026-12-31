//! FastAPI-compatible JSON error envelopes and security headers for OpenWhisper's HTTP API.

use axum::Json;
use axum::http::header::{CACHE_CONTROL, HeaderName, HeaderValue, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::api::control::AppControlError;
use crate::error::AutomationError;

/// Standard OpenWhisper error JSON envelope: `{"error": {"code": ..., "message": ...}}`.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub extra_headers: HeaderMap,
}

impl ApiError {
    #[must_use]
    pub fn new(status: StatusCode, code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            extra_headers: HeaderMap::new(),
        }
    }

    #[must_use]
    pub fn with_header(mut self, name: HeaderName, value: HeaderValue) -> Self {
        self.extra_headers.insert(name, value);
        self
    }

    #[must_use]
    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "A valid bearer token is required.",
        )
        .with_header(WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))
    }

    #[must_use]
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    #[must_use]
    pub fn permission_denied(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "permission_denied", message)
    }

    #[must_use]
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }

    #[must_use]
    pub fn method_not_allowed(allow: &'static str) -> Self {
        let mut err = Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "Method Not Allowed",
        );
        if let Ok(val) = HeaderValue::from_str(allow) {
            err.extra_headers.insert(axum::http::header::ALLOW, val);
        }
        err
    }

    #[must_use]
    pub fn invalid_query(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_query", message)
    }

    #[must_use]
    pub fn invalid_parameters(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_parameters",
            message,
        )
    }

    #[must_use]
    pub fn default_invalid_parameters() -> Self {
        Self::invalid_parameters("Invalid request parameters. See /openapi.json for the contract.")
    }

    #[must_use]
    pub fn request_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request_too_large",
            "The request body is too large.",
        )
    }

    #[must_use]
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(StatusCode::SERVICE_UNAVAILABLE, "unavailable", message)
    }

    #[must_use]
    pub fn database_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "database_unavailable",
            "History is temporarily unavailable. Retry the request.",
        )
    }

    /// JSON body matching FastAPI's OpenWhisper error contract.
    #[must_use]
    pub fn body_json(&self) -> Value {
        json!({
            "error": {
                "code": self.code,
                "message": self.message,
            }
        })
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = self.body_json();
        let mut resp = (self.status, Json(body)).into_response();
        apply_security_headers(resp.headers_mut());
        for (k, v) in self.extra_headers {
            if let Some(name) = k {
                resp.headers_mut().insert(name, v);
            }
        }
        resp
    }
}

impl From<AppControlError> for ApiError {
    fn from(err: AppControlError) -> Self {
        match err {
            AppControlError::Busy(msg) => Self::new(StatusCode::CONFLICT, "busy", msg),
            AppControlError::NotFound(msg) => Self::not_found(msg),
            AppControlError::Refused(msg) => {
                Self::new(StatusCode::UNPROCESSABLE_ENTITY, "refused", msg)
            }
            AppControlError::Unavailable(msg) => Self::unavailable(msg),
            AppControlError::PermissionDenied { message, .. } => Self::permission_denied(message),
        }
    }
}

impl From<AutomationError> for ApiError {
    fn from(err: AutomationError) -> Self {
        match err {
            AutomationError::Validation(msg) => Self::invalid_parameters(msg),
            AutomationError::PermissionDenied { message, .. } => Self::permission_denied(message),
            AutomationError::ConsentDeclined(msg) => Self::forbidden(msg),
            AutomationError::NotFound(msg) => Self::not_found(msg),
            AutomationError::Control { code, message } => {
                let status = match code.as_str() {
                    "busy" => StatusCode::CONFLICT,
                    "not_found" => StatusCode::NOT_FOUND,
                    "refused" => StatusCode::UNPROCESSABLE_ENTITY,
                    _ => StatusCode::SERVICE_UNAVAILABLE,
                };
                Self::new(status, code, message)
            }
            AutomationError::Database(_) => Self::database_unavailable(),
            _ => Self::unavailable("RustyWhisper couldn't do that right now. Try again."),
        }
    }
}

/// Apply OpenWhisper's standard security headers (`Cache-Control: no-store`, `X-Content-Type-Options: nosniff`).
pub fn apply_security_headers(headers: &mut HeaderMap) {
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
}
