use http::StatusCode;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    Client,

    Provider,

    Gateway,

    Abandoned,
}

impl FaultKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "bad_request",
            Self::Provider => "upstream_error",
            Self::Gateway => "gateway_error",
            Self::Abandoned => "abandoned",
        }
    }
}

#[derive(Debug, Clone, Error)]
#[error("{message}")]
pub struct Fault {
    pub kind: FaultKind,
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub retry_after: Option<Duration>,

    pub internal_detail: Option<String>,

    pub midstream: bool,
}

pub type GatewayResult<T> = Result<T, Fault>;

impl Fault {
    pub fn new(
        kind: FaultKind,
        status: StatusCode,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            status,
            code: code.into(),
            message: message.into(),
            retry_after: None,
            internal_detail: None,
            midstream: false,
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Client,
            StatusCode::BAD_REQUEST,
            "invalid_request",
            message,
        )
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Client,
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            message,
        )
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Client,
            StatusCode::FORBIDDEN,
            "forbidden",
            message,
        )
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Client,
            StatusCode::NOT_FOUND,
            "not_found",
            message,
        )
    }

    pub fn rate_limited(message: impl Into<String>, retry_after: Option<Duration>) -> Self {
        let mut f = Self::new(
            FaultKind::Client,
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            message,
        );
        f.retry_after = retry_after;
        f
    }

    pub fn budget_exceeded(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Client,
            StatusCode::TOO_MANY_REQUESTS,
            "budget_exceeded",
            message,
        )
    }

    pub fn is_budget_exceeded(&self) -> bool {
        self.code == "budget_exceeded"
    }

    pub fn provider_status(status: StatusCode, message: impl Into<String>) -> Self {
        let code = match status.as_u16() {
            429 => "upstream_rate_limited",
            401 | 403 => "upstream_auth_error",
            404 => "upstream_model_not_found",
            400 | 422 => "upstream_bad_request",
            500..=599 => "upstream_server_error",
            _ => "upstream_error",
        };
        let kind =
            if status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY {
                FaultKind::Client
            } else {
                FaultKind::Provider
            };
        Self::new(kind, status, code, message)
    }

    pub fn provider_network(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Provider,
            StatusCode::BAD_GATEWAY,
            "upstream_network_error",
            message,
        )
    }

    pub fn provider_timeout(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Provider,
            StatusCode::GATEWAY_TIMEOUT,
            "upstream_timeout",
            message,
        )
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Gateway,
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            message,
        )
    }

    pub fn abandoned(message: impl Into<String>) -> Self {
        Self::new(
            FaultKind::Abandoned,
            StatusCode::from_u16(499).unwrap_or(StatusCode::REQUEST_TIMEOUT),
            "abandoned",
            message,
        )
    }

    pub fn with_retry_after(mut self, duration: Option<Duration>) -> Self {
        self.retry_after = duration;
        self
    }

    pub fn with_internal(mut self, detail: impl Into<String>) -> Self {
        self.internal_detail = Some(detail.into());
        self
    }

    pub fn with_midstream(mut self) -> Self {
        self.midstream = true;
        self
    }

    pub fn is_retryable(&self) -> bool {
        if self.midstream || self.kind != FaultKind::Provider {
            return false;
        }
        matches!(
            self.code.as_str(),
            "upstream_network_error" | "upstream_timeout" | "upstream_server_error"
        ) || self.status.is_server_error()
    }

    pub fn allows_fallback(&self) -> bool {
        if self.midstream {
            return false;
        }
        match self.kind {
            FaultKind::Provider => true,
            FaultKind::Client | FaultKind::Gateway | FaultKind::Abandoned => false,
        }
    }

    pub fn is_provider_misconfigured(&self) -> bool {
        self.kind == FaultKind::Provider
            && (self.status == StatusCode::UNAUTHORIZED || self.status == StatusCode::FORBIDDEN)
    }

    pub fn triggers_cooldown(&self) -> bool {
        self.kind == FaultKind::Provider && self.status == StatusCode::TOO_MANY_REQUESTS
    }
}
