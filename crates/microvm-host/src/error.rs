use http::StatusCode;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SandboxFailure {
    DiskTooSmall {
        #[serde(rename = "neededGiB", skip_serializing_if = "Option::is_none")]
        needed_gib: Option<f64>,
    },
    DataExpired,
}

#[derive(Debug, Error)]
pub enum HostError {
    #[error("{message}")]
    Unauthorized { code: &'static str, message: String },
    #[error("{message}")]
    BadRequest {
        code: &'static str,
        message: String,
        failure: Option<SandboxFailure>,
    },
    #[error("{message}")]
    NotFound { message: String },
    #[error("{message}")]
    Conflict {
        code: &'static str,
        message: String,
        retryable: bool,
    },
    #[error("{message}")]
    CapacityExhausted { message: String },
    #[error("{message}")]
    PayloadTooLarge { code: &'static str, message: String },
    #[error("{message}")]
    Timeout { code: &'static str, message: String },
    #[error("{message}")]
    Internal {
        code: &'static str,
        message: String,
        retryable: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retryable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<SandboxFailure>,
}

impl HostError {
    pub fn unauthorized(code: &'static str, message: impl Into<String>) -> Self {
        Self::Unauthorized {
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self::BadRequest {
            code,
            message: message.into(),
            failure: None,
        }
    }

    pub fn disk_too_small(message: impl Into<String>, needed_gib: Option<f64>) -> Self {
        Self::BadRequest {
            code: "disk_too_small",
            message: message.into(),
            failure: Some(SandboxFailure::DiskTooSmall { needed_gib }),
        }
    }

    pub fn not_found(sandbox_id: &str) -> Self {
        Self::NotFound {
            message: format!("Sandbox '{sandbox_id}' not found"),
        }
    }

    pub fn conflict(code: &'static str, message: impl Into<String>, retryable: bool) -> Self {
        Self::Conflict {
            code,
            message: message.into(),
            retryable,
        }
    }

    pub fn capacity(message: impl Into<String>) -> Self {
        Self::CapacityExhausted {
            message: message.into(),
        }
    }

    pub fn payload_too_large(code: &'static str, message: impl Into<String>) -> Self {
        Self::PayloadTooLarge {
            code,
            message: message.into(),
        }
    }

    pub fn timeout(code: &'static str, message: impl Into<String>) -> Self {
        Self::Timeout {
            code,
            message: message.into(),
        }
    }

    pub fn internal(code: &'static str, message: impl Into<String>, retryable: bool) -> Self {
        Self::Internal {
            code,
            message: message.into(),
            retryable,
        }
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Unauthorized { .. } => StatusCode::UNAUTHORIZED,
            Self::BadRequest { .. } => StatusCode::BAD_REQUEST,
            Self::NotFound { .. } => StatusCode::NOT_FOUND,
            Self::Conflict { .. } => StatusCode::CONFLICT,
            Self::CapacityExhausted { .. } => StatusCode::SERVICE_UNAVAILABLE,
            Self::PayloadTooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Timeout { .. } => StatusCode::GATEWAY_TIMEOUT,
            Self::Internal { .. } => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    pub fn body(&self) -> ErrorBody {
        match self {
            Self::Unauthorized { code, message } => ErrorBody {
                code: (*code).to_string(),
                message: message.clone(),
                retryable: Some(false),
                failure: None,
            },
            Self::BadRequest {
                code,
                message,
                failure,
            } => ErrorBody {
                code: (*code).to_string(),
                message: message.clone(),
                retryable: Some(false),
                failure: failure.clone(),
            },
            Self::NotFound { message } => ErrorBody {
                code: "not_found".to_string(),
                message: message.clone(),
                retryable: Some(false),
                failure: None,
            },
            Self::Conflict {
                code,
                message,
                retryable,
            } => ErrorBody {
                code: (*code).to_string(),
                message: message.clone(),
                retryable: Some(*retryable),
                failure: None,
            },
            Self::CapacityExhausted { message } => ErrorBody {
                code: "capacity_exhausted".to_string(),
                message: message.clone(),
                retryable: Some(true),
                failure: None,
            },
            Self::PayloadTooLarge { code, message } => ErrorBody {
                code: (*code).to_string(),
                message: message.clone(),
                retryable: Some(false),
                failure: None,
            },
            Self::Timeout { code, message } => ErrorBody {
                code: (*code).to_string(),
                message: message.clone(),
                retryable: Some(true),
                failure: None,
            },
            Self::Internal {
                code,
                message,
                retryable,
            } => ErrorBody {
                code: (*code).to_string(),
                message: message.clone(),
                retryable: Some(*retryable),
                failure: None,
            },
        }
    }
}

pub type HostResult<T> = Result<T, HostError>;
