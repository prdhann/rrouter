use async_trait::async_trait;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use parking_lot::Mutex;
use rand::RngCore;
use rrouter_core::{ClientContext, Fault, GatewayResult, Plugin, PluginAction, ProviderKeyStatus};
use rrouter_store::{constant_time_eq, AlertConfig, GatewayStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

use crate::auth::{is_loopback_bind, verify_admin};
use crate::AppState;

const DEFAULT_ALERT_DEDUPE_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_ALERT_RATE_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_ALERT_MAX_PER_WINDOW: usize = 20;
const MAX_ALERT_DEDUPE_KEYS: usize = 2048;

#[derive(Debug)]
struct AlertRateLimiter {
    dedupe_window: Duration,
    rate_window: Duration,
    max_per_window: usize,
    last_sent_by_key: HashMap<String, Instant>,
    recent_sends: VecDeque<Instant>,
}

impl AlertRateLimiter {
    fn new(dedupe_window: Duration, rate_window: Duration, max_per_window: usize) -> Self {
        Self {
            dedupe_window,
            rate_window,
            max_per_window: max_per_window.max(1),
            last_sent_by_key: HashMap::new(),
            recent_sends: VecDeque::new(),
        }
    }

    fn allow(&mut self, key: &str, now: Instant) -> bool {
        while let Some(&front) = self.recent_sends.front() {
            if now.duration_since(front) >= self.rate_window {
                self.recent_sends.pop_front();
            } else {
                break;
            }
        }
        if self.recent_sends.len() >= self.max_per_window {
            return false;
        }
        if let Some(&prev) = self.last_sent_by_key.get(key) {
            if now.duration_since(prev) < self.dedupe_window {
                return false;
            }
        }
        if self.last_sent_by_key.len() >= MAX_ALERT_DEDUPE_KEYS {
            self.last_sent_by_key
                .retain(|_, ts| now.duration_since(*ts) < self.dedupe_window);
            if self.last_sent_by_key.len() >= MAX_ALERT_DEDUPE_KEYS {
                self.last_sent_by_key.clear();
            }
        }
        self.last_sent_by_key.insert(key.to_string(), now);
        self.recent_sends.push_back(now);
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertEvent {
    pub event: String,
    pub severity: String,
    pub message: String,
    pub timestamp: String,
}

#[derive(Clone)]
pub struct AlertDispatcher {
    store: Arc<GatewayStore>,
    http: reqwest::Client,
    tx: mpsc::Sender<AlertEvent>,
    telegram_api_base: String,
    limiter: Arc<Mutex<AlertRateLimiter>>,
}

impl std::fmt::Debug for AlertDispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertDispatcher").finish()
    }
}

impl AlertDispatcher {
    pub fn new(store: Arc<GatewayStore>, http: reqwest::Client) -> Self {
        Self::with_limits(
            store,
            http,
            DEFAULT_ALERT_DEDUPE_WINDOW,
            DEFAULT_ALERT_RATE_WINDOW,
            DEFAULT_ALERT_MAX_PER_WINDOW,
        )
    }

    pub fn with_limits(
        store: Arc<GatewayStore>,
        http: reqwest::Client,
        dedupe_window: Duration,
        rate_window: Duration,
        max_per_window: usize,
    ) -> Self {
        let telegram_api_base = std::env::var("RROUTER_TELEGRAM_API_BASE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "https://api.telegram.org".to_string());

        let (tx, mut rx) = mpsc::channel::<AlertEvent>(256);
        if tokio::runtime::Handle::try_current().is_ok() {
            let st = store.clone();
            let client = http.clone();
            let tg_base = telegram_api_base.clone();
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    let cfg = st.cached_alert_config();
                    let _ = deliver_alert(&client, &tg_base, st.allowed_webhook_hosts(), &cfg, &ev)
                        .await;
                }
            });
        }

        Self {
            store,
            http,
            tx,
            telegram_api_base,
            limiter: Arc::new(Mutex::new(AlertRateLimiter::new(
                dedupe_window,
                rate_window,
                max_per_window,
            ))),
        }
    }

    pub fn emit(
        &self,
        event: impl Into<String>,
        severity: &str,
        message: impl Into<String>,
    ) -> bool {
        let ev_name = event.into();
        let dedupe_key = ev_name.clone();
        self.emit_keyed(dedupe_key, ev_name, severity, message)
    }

    pub fn emit_keyed(
        &self,
        dedupe_key: impl Into<String>,
        event: impl Into<String>,
        severity: &str,
        message: impl Into<String>,
    ) -> bool {
        let key = dedupe_key.into();
        if !self.limiter.lock().allow(&key, Instant::now()) {
            return false;
        }
        let ev = AlertEvent {
            event: event.into(),
            severity: severity.to_string(),
            message: message.into(),
            timestamp: Utc::now().to_rfc3339(),
        };
        self.tx.try_send(ev).is_ok()
    }

    pub async fn send_test(&self) -> GatewayResult<()> {
        let cfg = self.store.get_alert_config_async().await?;
        if cfg.webhook_url.is_none()
            && (cfg.telegram_bot_token.is_none() || cfg.telegram_chat_id.is_none())
        {
            return Err(Fault::bad_request(
                "no webhook_url or telegram_bot_token + telegram_chat_id configured",
            ));
        }
        let ev = AlertEvent {
            event: "test_alert".into(),
            severity: "info".into(),
            message: "rrouter test alert notification".into(),
            timestamp: Utc::now().to_rfc3339(),
        };
        deliver_alert(
            &self.http,
            &self.telegram_api_base,
            self.store.allowed_webhook_hosts(),
            &cfg,
            &ev,
        )
        .await
    }
}

async fn deliver_alert(
    http: &reqwest::Client,
    telegram_api_base: &str,
    allowed_webhook_hosts: &[String],
    cfg: &AlertConfig,
    ev: &AlertEvent,
) -> GatewayResult<()> {
    if let Some(url) = cfg.webhook_url.as_deref().filter(|s| !s.trim().is_empty()) {
        rrouter_core::validate_outbound_url(
            url.trim(),
            allowed_webhook_hosts,
            "webhook_url",
            "allowed_webhook_hosts",
        )?;
        let resp = tokio::time::timeout(Duration::from_secs(10), http.post(url).json(ev).send())
            .await
            .map_err(|_| Fault::provider_timeout("webhook alert timed out"))?
            .map_err(|e| {
                Fault::provider_network("webhook alert request failed").with_internal(e.to_string())
            })?;
        if !resp.status().is_success() {
            return Err(Fault::provider_network(format!(
                "webhook returned HTTP {}",
                resp.status().as_u16()
            )));
        }
    }

    if let (Some(tok), Some(chat_id)) = (
        cfg.telegram_bot_token
            .as_ref()
            .filter(|s| !s.trim().is_empty()),
        cfg.telegram_chat_id
            .as_ref()
            .filter(|s| !s.trim().is_empty()),
    ) {
        rrouter_core::validate_telegram_bot_token(tok)?;
        let base = telegram_api_base.trim().trim_end_matches('/');
        rrouter_core::validate_outbound_url(
            base,
            allowed_webhook_hosts,
            "telegram_api_base",
            "allowed_webhook_hosts",
        )?;
        let tg_url = format!("{base}/bot{}/sendMessage", tok.trim());
        let text = format!(
            "[rrouter:{}] {}\n{}",
            ev.severity.to_uppercase(),
            ev.event,
            ev.message
        );
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            http.post(&tg_url)
                .json(&json!({ "chat_id": chat_id, "text": text }))
                .send(),
        )
        .await
        .map_err(|_| Fault::provider_timeout("telegram alert timed out"))?
        .map_err(|e| {
            Fault::provider_network("telegram alert request failed").with_internal(e.to_string())
        })?;
        if !resp.status().is_success() {
            return Err(Fault::provider_network(format!(
                "telegram API returned HTTP {}",
                resp.status().as_u16()
            )));
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct ObservabilityPlugin {
    store: Arc<GatewayStore>,
    alerts: AlertDispatcher,
    otlp_tx: Option<mpsc::Sender<Value>>,
}

impl std::fmt::Debug for ObservabilityPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObservabilityPlugin")
            .field("otlp_enabled", &self.otlp_tx.is_some())
            .finish()
    }
}

impl ObservabilityPlugin {
    pub fn new(
        store: Arc<GatewayStore>,
        alerts: AlertDispatcher,
        http: reqwest::Client,
        configured_otlp_endpoint: Option<&str>,
    ) -> Self {
        let endpoint = configured_otlp_endpoint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
                    .or_else(|_| std::env::var("RROUTER_OTLP_ENDPOINT"))
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            });

        let otlp_tx = if let Some(ep) = endpoint {
            if let Err(err) = rrouter_core::validate_outbound_url(
                &ep,
                store.allowed_webhook_hosts(),
                "otlp_endpoint",
                "allowed_webhook_hosts",
            ) {
                tracing::warn!("disabling OTLP exporter due to invalid endpoint: {err}");
                None
            } else {
                let traces_url = if ep.ends_with("/v1/traces") {
                    ep
                } else {
                    format!("{}/v1/traces", ep.trim_end_matches('/'))
                };
                let (tx, mut rx) = mpsc::channel::<Value>(1024);
                if tokio::runtime::Handle::try_current().is_ok() {
                    tokio::spawn(async move {
                        let mut batch: Vec<Value> = Vec::with_capacity(32);
                        let mut tick = tokio::time::interval(Duration::from_millis(200));
                        loop {
                            tokio::select! {
                                maybe_span = rx.recv() => {
                                    match maybe_span {
                                        Some(span) => {
                                            batch.push(span);
                                            if batch.len() >= 32 {
                                                flush_otlp_spans(&http, &traces_url, &mut batch).await;
                                            }
                                        }
                                        None => {
                                            if !batch.is_empty() {
                                                flush_otlp_spans(&http, &traces_url, &mut batch).await;
                                            }
                                            break;
                                        }
                                    }
                                }
                                _ = tick.tick() => {
                                    if !batch.is_empty() {
                                        flush_otlp_spans(&http, &traces_url, &mut batch).await;
                                    }
                                }
                            }
                        }
                    });
                }
                Some(tx)
            }
        } else {
            None
        };

        Self {
            store,
            alerts,
            otlp_tx,
        }
    }
}

async fn flush_otlp_spans(http: &reqwest::Client, url: &str, batch: &mut Vec<Value>) {
    let spans = std::mem::take(batch);
    let payload = json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [
                    { "key": "service.name", "value": { "stringValue": "rrouter" } },
                    { "key": "service.version", "value": { "stringValue": env!("CARGO_PKG_VERSION") } }
                ]
            },
            "scopeSpans": [{
                "scope": { "name": "rrouter.gateway", "version": env!("CARGO_PKG_VERSION") },
                "spans": spans
            }]
        }]
    });
    let _ =
        tokio::time::timeout(Duration::from_secs(5), http.post(url).json(&payload).send()).await;
}

fn random_hex(bytes_len: usize) -> String {
    let mut buf = vec![0u8; bytes_len];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

fn parse_traceparent(raw: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = raw.trim().split('-').collect();
    if parts.len() == 4
        && parts[1].len() == 32
        && parts[1].chars().all(|c| c.is_ascii_hexdigit())
        && parts[2].len() == 16
        && parts[2].chars().all(|c| c.is_ascii_hexdigit())
    {
        Some((parts[1].to_lowercase(), parts[2].to_lowercase()))
    } else {
        None
    }
}

#[async_trait]
impl Plugin for ObservabilityPlugin {
    fn name(&self) -> &'static str {
        "observability"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        let (trace_id, parent_span_id) = cx
            .metadata
            .get("traceparent")
            .and_then(|tp| parse_traceparent(tp))
            .map(|(t, p)| (t, Some(p)))
            .unwrap_or_else(|| (random_hex(16), None));
        let span_id = random_hex(8);
        let start_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);

        cx.metadata
            .insert("otel_trace_id".to_string(), trace_id.clone());
        cx.metadata.insert("otel_span_id".to_string(), span_id);
        cx.metadata
            .insert("otel_start_nanos".to_string(), start_nanos.to_string());
        if let Some(parent) = parent_span_id {
            cx.metadata
                .insert("otel_parent_span_id".to_string(), parent);
        }
        cx.response_headers
            .insert("x-trace-id".to_string(), trace_id);
        Ok(PluginAction::Continue)
    }

    async fn on_client_end(&self, cx: &ClientContext, result: &Result<(), Fault>) {
        let cfg = self.store.cached_alert_config();
        {
            if cfg.on_budget_warning {
                let key_name = cx
                    .key_profile
                    .as_ref()
                    .map(|p| p.name.as_str())
                    .unwrap_or("unknown");
                if let Some(w) = cx.response_headers.get("x-rrouter-budget-warning") {
                    self.alerts.emit_keyed(
                        format!("budget_warning:{key_name}"),
                        "budget_warning",
                        "warning",
                        format!("Client key `{key_name}`: {w}"),
                    );
                } else if let Err(fault) = result {
                    if fault.is_budget_exceeded() {
                        self.alerts.emit_keyed(
                            format!("budget_exceeded:{key_name}"),
                            "budget_exceeded",
                            "critical",
                            fault.message.clone(),
                        );
                    }
                }
            }
            if cfg.on_provider_unhealthy {
                if let Err(fault) = result {
                    if fault.kind == rrouter_core::FaultKind::Provider {
                        let route_label = cx.resolved_route.as_deref().unwrap_or("direct");
                        self.alerts.emit_keyed(
                            format!("provider_failure:{route_label}"),
                            "provider_failure",
                            "error",
                            format!("Route `{:?}` failed: {}", cx.resolved_route, fault.message),
                        );
                    }
                }
            }
        }

        let Some(ref tx) = self.otlp_tx else {
            return;
        };
        let trace_id = cx
            .metadata
            .get("otel_trace_id")
            .cloned()
            .unwrap_or_else(|| random_hex(16));
        let span_id = cx
            .metadata
            .get("otel_span_id")
            .cloned()
            .unwrap_or_else(|| random_hex(8));
        let start_nanos: u64 = cx
            .metadata
            .get("otel_start_nanos")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let end_nanos = start_nanos.saturating_add(cx.latency_ms.saturating_mul(1_000_000));
        let model = cx.final_model.as_deref().unwrap_or(&cx.request.model);
        let provider = cx.final_provider_id.as_deref().unwrap_or("none");
        let usage = cx.usage.unwrap_or_default();

        let mut span = json!({
            "traceId": trace_id,
            "spanId": span_id,
            "name": format!("{} {}", cx.endpoint, model),
            "kind": 2,
            "startTimeUnixNano": start_nanos.to_string(),
            "endTimeUnixNano": end_nanos.to_string(),
            "status": {
                "code": if result.is_ok() { 1 } else { 2 }
            },
            "attributes": [
                { "key": "gen_ai.system", "value": { "stringValue": provider } },
                { "key": "gen_ai.request.model", "value": { "stringValue": model } },
                { "key": "gen_ai.usage.input_tokens", "value": { "intValue": usage.input_tokens.to_string() } },
                { "key": "gen_ai.usage.output_tokens", "value": { "intValue": usage.output_tokens.to_string() } },
                { "key": "rrouter.outcome", "value": { "stringValue": cx.outcome.as_str() } },
                { "key": "http.response.status_code", "value": { "intValue": cx.status_code.to_string() } }
            ]
        });
        if let Some(parent) = cx.metadata.get("otel_parent_span_id") {
            if let Some(obj) = span.as_object_mut() {
                obj.insert("parentSpanId".into(), json!(parent));
            }
        }
        let _ = tx.try_send(span);
    }
}

pub async fn metrics_handler(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let expected_token = state
        .boot
        .metrics_bearer_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("RROUTER_METRICS_TOKEN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });

    if let Some(expected) = expected_token {
        let provided = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| {
                s.trim()
                    .strip_prefix("Bearer ")
                    .or_else(|| s.trim().strip_prefix("bearer "))
            })
            .map(str::trim)
            .unwrap_or("");
        if !constant_time_eq(&expected, provided) {
            return (StatusCode::UNAUTHORIZED, "unauthorized metrics scrape").into_response();
        }
    } else if !state.boot.metrics_public
        && !is_loopback_bind(&state.boot.bind)
        && verify_admin(&state.store, &headers, false).await.is_err()
    {
        return (
            StatusCode::UNAUTHORIZED,
            "metrics requires RROUTER_METRICS_TOKEN or admin session on public bind",
        )
            .into_response();
    }

    let snap = state.store.snapshot();
    let metrics = state.store.runtime_metrics();

    let mut out = String::with_capacity(4096);
    out.push_str(
        "# HELP rrouter_requests_total Total gateway requests since process start by outcome.\n",
    );
    out.push_str("# TYPE rrouter_requests_total counter\n");
    out.push_str(&format!(
        "rrouter_requests_total{{outcome=\"ok\"}} {}\n",
        metrics.ok_requests
    ));
    out.push_str(&format!(
        "rrouter_requests_total{{outcome=\"fallback_ok\"}} {}\n",
        metrics.fallback_requests
    ));
    out.push_str(&format!(
        "rrouter_requests_total{{outcome=\"error\"}} {}\n",
        metrics.error_requests
    ));
    out.push_str(&format!(
        "rrouter_requests_total{{outcome=\"hedge_lost\"}} {}\n",
        metrics.hedge_lost_requests
    ));

    out.push_str(
        "# HELP rrouter_tokens_total Total tokens processed since process start by kind.\n",
    );
    out.push_str("# TYPE rrouter_tokens_total counter\n");
    out.push_str(&format!(
        "rrouter_tokens_total{{kind=\"input\"}} {}\n",
        metrics.input_tokens
    ));
    out.push_str(&format!(
        "rrouter_tokens_total{{kind=\"output\"}} {}\n",
        metrics.output_tokens
    ));
    out.push_str(&format!(
        "rrouter_tokens_total{{kind=\"cached\"}} {}\n",
        metrics.cached_tokens
    ));
    out.push_str(&format!(
        "rrouter_tokens_total{{kind=\"cache_write\"}} {}\n",
        metrics.cache_write_tokens
    ));
    out.push_str(&format!(
        "rrouter_tokens_total{{kind=\"reasoning\"}} {}\n",
        metrics.reasoning_tokens
    ));

    out.push_str(
        "# HELP rrouter_estimated_cost_usd_total Cumulative estimated USD spend since process start.\n",
    );
    out.push_str("# TYPE rrouter_estimated_cost_usd_total counter\n");
    out.push_str(&format!(
        "rrouter_estimated_cost_usd_total {:.8}\n",
        metrics.estimated_cost_usd
    ));

    out.push_str(
        "# HELP rrouter_hedge_estimated_cost_usd_total Cumulative estimated hedge USD spend since process start.\n",
    );
    out.push_str("# TYPE rrouter_hedge_estimated_cost_usd_total counter\n");
    out.push_str(&format!(
        "rrouter_hedge_estimated_cost_usd_total {:.8}\n",
        metrics.hedge_estimated_cost_usd
    ));

    out.push_str(
        "# HELP rrouter_dropped_logs_total Total usage_log entries dropped since process start.\n",
    );
    out.push_str("# TYPE rrouter_dropped_logs_total counter\n");
    out.push_str(&format!(
        "rrouter_dropped_logs_total {}\n",
        state.store.dropped_log_count()
    ));

    out.push_str("# HELP rrouter_active_client_keys Number of active non-expired client keys.\n");
    out.push_str("# TYPE rrouter_active_client_keys gauge\n");
    out.push_str(&format!(
        "rrouter_active_client_keys {}\n",
        snap.active_key_count
    ));

    out.push_str("# HELP rrouter_configured_providers Number of configured providers.\n");
    out.push_str("# TYPE rrouter_configured_providers gauge\n");
    out.push_str(&format!(
        "rrouter_configured_providers {}\n",
        snap.providers.len()
    ));

    out.push_str("# HELP rrouter_configured_routes Number of configured routes.\n");
    out.push_str("# TYPE rrouter_configured_routes gauge\n");
    out.push_str(&format!(
        "rrouter_configured_routes {}\n",
        snap.routes.len()
    ));

    out.push_str("# HELP rrouter_exact_cache_entries Number of cached responses in exact cache.\n");
    out.push_str("# TYPE rrouter_exact_cache_entries gauge\n");
    out.push_str(&format!(
        "rrouter_exact_cache_entries {}\n",
        state.exact_cache.len()
    ));

    let provider_statuses = state.routing.provider_health_statuses();
    if !provider_statuses.is_empty() {
        out.push_str(
            "# HELP rrouter_provider_healthy Provider health status (1=healthy, 0=unhealthy).\n",
        );
        out.push_str("# TYPE rrouter_provider_healthy gauge\n");
        for st in &provider_statuses {
            let pid = st.provider_id.replace('"', "");
            out.push_str(&format!(
                "rrouter_provider_healthy{{provider=\"{pid}\"}} {}\n",
                if st.healthy { 1 } else { 0 }
            ));
        }

        out.push_str(
            "# HELP rrouter_provider_requests_total Total upstream requests per provider since process start.\n",
        );
        out.push_str("# TYPE rrouter_provider_requests_total counter\n");
        for st in &provider_statuses {
            let pid = st.provider_id.replace('"', "");
            out.push_str(&format!(
                "rrouter_provider_requests_total{{provider=\"{pid}\"}} {}\n",
                st.total_requests
            ));
        }

        out.push_str(
            "# HELP rrouter_provider_failures_total Total upstream failures per provider since process start.\n",
        );
        out.push_str("# TYPE rrouter_provider_failures_total counter\n");
        for st in &provider_statuses {
            let pid = st.provider_id.replace('"', "");
            out.push_str(&format!(
                "rrouter_provider_failures_total{{provider=\"{pid}\"}} {}\n",
                st.total_failures
            ));
        }

        if provider_statuses.iter().any(|st| st.ewma_ttfb_ms.is_some()) {
            out.push_str(
                "# HELP rrouter_provider_ewma_ttfb_ms Exponentially weighted moving average TTFB in milliseconds per provider.\n",
            );
            out.push_str("# TYPE rrouter_provider_ewma_ttfb_ms gauge\n");
            for st in &provider_statuses {
                if let Some(ttfb) = st.ewma_ttfb_ms {
                    let pid = st.provider_id.replace('"', "");
                    out.push_str(&format!(
                        "rrouter_provider_ewma_ttfb_ms{{provider=\"{pid}\"}} {ttfb:.2}\n"
                    ));
                }
            }
        }

        out.push_str(
            "# HELP rrouter_provider_keys Number of provider keys by provider and runtime status.\n",
        );
        out.push_str("# TYPE rrouter_provider_keys gauge\n");
        for st in &provider_statuses {
            let pid = st.provider_id.replace('"', "");
            let rt_map = state
                .routing
                .key_pools()
                .runtime_statuses(&snap, &st.provider_id);
            let keys = snap
                .provider_keys
                .get(&st.provider_id)
                .cloned()
                .unwrap_or_default();
            let mut active_cnt = 0usize;
            let mut cd_cnt = 0usize;
            let mut dis_cnt = 0usize;
            for k in keys {
                match k.status {
                    ProviderKeyStatus::Disabled => dis_cnt += 1,
                    ProviderKeyStatus::Cooldown => cd_cnt += 1,
                    ProviderKeyStatus::Active => {
                        if rt_map.get(&k.id).is_some_and(|r| r.in_cooldown) {
                            cd_cnt += 1;
                        } else {
                            active_cnt += 1;
                        }
                    }
                }
            }
            out.push_str(&format!(
                "rrouter_provider_keys{{provider=\"{pid}\",status=\"active\"}} {active_cnt}\n"
            ));
            out.push_str(&format!(
                "rrouter_provider_keys{{provider=\"{pid}\",status=\"cooldown\"}} {cd_cnt}\n"
            ));
            out.push_str(&format!(
                "rrouter_provider_keys{{provider=\"{pid}\",status=\"disabled\"}} {dis_cnt}\n"
            ));
        }
    }

    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        out,
    )
        .into_response()
}
