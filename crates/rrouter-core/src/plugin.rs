use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    ApiFormat, AssembledResponse, ChatRequest, Fault, GatewayResult, KeyProfile, ProviderConfig,
    RouteTarget, StreamEvent, Usage,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    Ok,
    FallbackOk,
    Error,
    ErrorMidstream,
    ClientDisconnect,
    HedgeLost,
}

impl RequestOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::FallbackOk => "fallback_ok",
            Self::Error => "error",
            Self::ErrorMidstream => "error_midstream",
            Self::ClientDisconnect => "client_disconnect",
            Self::HedgeLost => "hedge_lost",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestLogEntry {
    pub id: String,
    pub timestamp: DateTime<Utc>,
    pub key_id: Option<String>,
    pub key_name: String,
    pub client_format: ApiFormat,
    pub endpoint: String,
    pub route: String,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_key_id: Option<String>,
    pub model: String,
    pub status_code: u16,
    pub outcome: RequestOutcome,
    pub attempts: u32,
    pub latency_ms: u64,
    pub ttfb_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub estimated_cost_usd: Option<f64>,
    pub vision_adapter_used: bool,
    pub session_id: Option<String>,
    pub error_code: Option<String>,
}

#[derive(Debug)]
pub enum PluginAction {
    Continue,

    Respond(AssembledResponse),
}

pub trait OutputFilter: Send + Sync + 'static {
    fn filter_event(&mut self, event: StreamEvent, out: &mut Vec<StreamEvent>)
        -> GatewayResult<()>;
}

pub struct ClientContext {
    pub request_id: String,
    pub started_at: DateTime<Utc>,
    pub client_format: ApiFormat,
    pub endpoint: String,
    pub key_profile: Option<KeyProfile>,
    pub session_id: Option<String>,
    pub request: ChatRequest,

    pub resolved_route: Option<String>,

    pub targets: Vec<RouteTarget>,

    pub final_provider_id: Option<String>,
    pub provider_key_id: Option<String>,
    pub final_model: Option<String>,
    pub attempts: u32,
    pub status_code: u16,
    pub outcome: RequestOutcome,
    pub ttfb_ms: Option<u64>,
    pub latency_ms: u64,
    pub usage: Option<Usage>,
    pub estimated_cost_usd: Option<f64>,
    pub vision_adapter_used: bool,
    pub error_code: Option<String>,
    pub assembled_response: Option<AssembledResponse>,
    pub metadata: HashMap<String, String>,
    pub response_headers: HashMap<String, String>,
    pub output_filters: Vec<Box<dyn OutputFilter>>,
    pub upstream_dispatched: bool,
    pub budget_reconciled: bool,
    pub drop_guards: Vec<Box<dyn std::any::Any + Send + Sync>>,
}

impl std::fmt::Debug for ClientContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientContext")
            .field("request_id", &self.request_id)
            .field("client_format", &self.client_format)
            .field("route", &self.resolved_route)
            .field("provider", &self.final_provider_id)
            .field("model", &self.final_model)
            .field("outcome", &self.outcome)
            .finish()
    }
}

impl ClientContext {
    pub fn new(
        client_format: ApiFormat,
        endpoint: impl Into<String>,
        request: ChatRequest,
        key_profile: Option<KeyProfile>,
        session_id: Option<String>,
    ) -> Self {
        Self {
            request_id: uuid::Uuid::new_v4().to_string(),
            started_at: Utc::now(),
            client_format,
            endpoint: endpoint.into(),
            key_profile,
            session_id,
            request,
            resolved_route: None,
            targets: Vec::new(),
            final_provider_id: None,
            provider_key_id: None,
            final_model: None,
            attempts: 0,
            status_code: 200,
            outcome: RequestOutcome::Ok,
            ttfb_ms: None,
            latency_ms: 0,
            usage: None,
            estimated_cost_usd: None,
            vision_adapter_used: false,
            error_code: None,
            assembled_response: None,
            metadata: HashMap::new(),
            response_headers: HashMap::new(),
            output_filters: Vec::new(),
            upstream_dispatched: false,
            budget_reconciled: false,
            drop_guards: Vec::new(),
        }
    }

    pub fn add_output_filter(&mut self, filter: impl OutputFilter) {
        self.output_filters.push(Box::new(filter));
    }

    pub fn add_drop_guard(&mut self, guard: impl Send + Sync + 'static) {
        self.drop_guards.push(Box::new(guard));
    }

    pub fn to_log_entry(&self) -> RequestLogEntry {
        RequestLogEntry {
            id: self.request_id.clone(),
            timestamp: self.started_at,
            key_id: self.key_profile.as_ref().map(|p| p.key_id.clone()),
            key_name: self
                .key_profile
                .as_ref()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "local-dev".to_string()),
            client_format: self.client_format,
            endpoint: self.endpoint.clone(),
            route: self
                .resolved_route
                .clone()
                .unwrap_or_else(|| self.request.model.clone()),
            provider_id: self
                .final_provider_id
                .clone()
                .unwrap_or_else(|| "none".to_string()),
            provider_key_id: self.provider_key_id.clone(),
            model: self
                .final_model
                .clone()
                .unwrap_or_else(|| self.request.model.clone()),
            status_code: self.status_code,
            outcome: self.outcome,
            attempts: self.attempts,
            latency_ms: self.latency_ms,
            ttfb_ms: self.ttfb_ms,
            input_tokens: self.usage.map(|u| u.input_tokens),
            output_tokens: self.usage.map(|u| u.output_tokens),
            cached_input_tokens: self.usage.map(|u| u.cached_input_tokens),
            cache_write_input_tokens: self.usage.map(|u| u.cache_write_input_tokens),
            reasoning_tokens: self.usage.map(|u| u.reasoning_tokens),
            estimated_cost_usd: self.estimated_cost_usd,
            vision_adapter_used: self.vision_adapter_used,
            session_id: self.session_id.clone(),
            error_code: self.error_code.clone(),
        }
    }
}

#[derive(Clone)]
pub struct ProviderContext {
    pub request_id: String,
    pub route_name: Option<String>,
    pub client_key_id: Option<String>,
    pub client_key_name: Option<String>,
    pub session_id: Option<String>,
    pub attempt_index: u32,
    pub target: RouteTarget,
    pub provider: ProviderConfig,
    pub selected_key_id: Option<String>,
    pub selected_secret_ref: Option<String>,
    pub request: ChatRequest,
    pub headers: HashMap<String, String>,
    pub ttfb_ms: Option<u64>,
    pub latency_ms: u64,
    pub status_code: Option<u16>,
    pub hedge_lost: bool,
    pub vision_adapter_used: bool,
}

impl std::fmt::Debug for ProviderContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderContext")
            .field("request_id", &self.request_id)
            .field("route_name", &self.route_name)
            .field("attempt_index", &self.attempt_index)
            .field("target", &self.target)
            .field("selected_key_id", &self.selected_key_id)
            .field("headers_count", &self.headers.len())
            .field("status_code", &self.status_code)
            .finish()
    }
}

#[async_trait]
pub trait Plugin: Send + Sync + 'static {
    fn name(&self) -> &'static str;

    async fn on_client(&self, _cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        Ok(PluginAction::Continue)
    }

    async fn on_provider(&self, _px: &mut ProviderContext) -> GatewayResult<()> {
        Ok(())
    }

    async fn on_provider_end(&self, _px: &ProviderContext, _result: &Result<(), Fault>) {}

    async fn on_client_end(&self, _cx: &ClientContext, _result: &Result<(), Fault>) {}
}

#[async_trait]
impl<P: Plugin + ?Sized> Plugin for Arc<P> {
    fn name(&self) -> &'static str {
        (**self).name()
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        (**self).on_client(cx).await
    }

    async fn on_provider(&self, px: &mut ProviderContext) -> GatewayResult<()> {
        (**self).on_provider(px).await
    }

    async fn on_provider_end(&self, px: &ProviderContext, result: &Result<(), Fault>) {
        (**self).on_provider_end(px, result).await
    }

    async fn on_client_end(&self, cx: &ClientContext, result: &Result<(), Fault>) {
        (**self).on_client_end(cx, result).await
    }
}

#[async_trait]
pub trait CredentialSource: Send + Sync + 'static {
    async fn resolve_headers(
        &self,
        provider: &ProviderConfig,
    ) -> GatewayResult<HashMap<String, String>>;

    async fn resolve_headers_with_ref(
        &self,
        provider: &ProviderConfig,
        secret_ref: Option<&str>,
    ) -> GatewayResult<HashMap<String, String>> {
        let _ = secret_ref;
        self.resolve_headers(provider).await
    }
}
