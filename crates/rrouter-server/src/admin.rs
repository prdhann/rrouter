use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Json;
use rrouter_core::{
    Fault, KeyProfile, ModelFlags, ModelPrice, ProviderConfig, ProviderKeyRecord,
    ProviderKeyStatus, RouteConfig,
};
use rrouter_plugins::{route_vision_warnings, test_provider_key_connection};
use rrouter_store::{
    constant_time_eq, AlertConfig, AuditQuery, BulkKeyAction, BulkKeyImportOptions, LogQuery,
    ProviderKeyPatch,
};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use crate::auth::{
    admin_credentials, build_session_cookie, clear_session_cookie_with_secure, extract_cookie,
    verify_admin, ADMIN_COOKIE_NAME,
};
use crate::AppState;

#[derive(RustEmbed)]
#[folder = "../../ui/dist"]
struct UiAssets;

fn admin_err(f: &Fault) -> Response {
    (
        f.status,
        Json(json!({ "error": { "code": f.code, "message": f.message } })),
    )
        .into_response()
}

pub struct PeerAddr(pub Option<SocketAddr>);

impl<S: Send + Sync> FromRequestParts<S> for PeerAddr {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|ci| ci.0),
        ))
    }
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        other => other,
    }
}

fn ip_matches_entry(ip: IpAddr, entry: &str) -> bool {
    let ip = normalize_ip(ip);
    let entry = entry.trim();
    if let Some((net_raw, prefix_raw)) = entry.split_once('/') {
        let (Ok(net), Ok(prefix)) = (
            net_raw.trim().parse::<IpAddr>(),
            prefix_raw.trim().parse::<u32>(),
        ) else {
            return false;
        };
        match (ip, normalize_ip(net)) {
            (IpAddr::V4(a), IpAddr::V4(b)) if prefix <= 32 => {
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                (u32::from(a) & mask) == (u32::from(b) & mask)
            }
            (IpAddr::V6(a), IpAddr::V6(b)) if prefix <= 128 => {
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                (u128::from(a) & mask) == (u128::from(b) & mask)
            }
            _ => false,
        }
    } else if let Ok(exact) = entry.parse::<IpAddr>() {
        ip == normalize_ip(exact)
    } else {
        false
    }
}

fn is_trusted_proxy(ip: IpAddr, trusted_proxies: &[String]) -> bool {
    trusted_proxies.iter().any(|e| ip_matches_entry(ip, e))
}

pub fn extract_client_ip(
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    trusted_proxies: &[String],
) -> String {
    let Some(peer_addr) = peer else {
        return "local".to_string();
    };
    let peer_ip = normalize_ip(peer_addr.ip());
    if !is_trusted_proxy(peer_ip, trusted_proxies) {
        return peer_ip.to_string();
    }

    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        let hops: Vec<IpAddr> = xff
            .split(',')
            .map(str::trim)
            .filter_map(|s| s.parse::<IpAddr>().ok().map(normalize_ip))
            .collect();
        if !hops.is_empty() {
            for hop in hops.iter().rev() {
                if !is_trusted_proxy(*hop, trusted_proxies) {
                    return hop.to_string();
                }
            }
            return hops[0].to_string();
        }
    }

    if let Some(xri) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|s| s.parse::<IpAddr>().ok().map(normalize_ip))
    {
        return xri.to_string();
    }

    peer_ip.to_string()
}

#[derive(Debug, Deserialize)]
pub struct LoginPayload {
    pub username: String,
    pub password: String,
}

pub async fn login_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    Json(payload): Json<LoginPayload>,
) -> Response {
    const MAX_FAILURES: u32 = 10;
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
    let client_ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
    {
        let mut map = state.login_failures.lock();
        if map.len() > 4096 {
            map.retain(|_, (_, started)| started.elapsed() < WINDOW);
        }
        if let Some(entry) = map.get_mut(&client_ip) {
            if entry.1.elapsed() >= WINDOW {
                *entry = (0, std::time::Instant::now());
            }
            if entry.0 >= MAX_FAILURES {
                return admin_err(&Fault::rate_limited(
                    "too many failed logins, try again in a minute",
                    Some(WINDOW),
                ));
            }
        }
    }
    let (expected_user, expected_pass) = admin_credentials();
    let user_ok = constant_time_eq(&payload.username, &expected_user);
    let pass_ok = constant_time_eq(&payload.password, &expected_pass);
    if !(user_ok && pass_ok) {
        {
            let mut map = state.login_failures.lock();
            let entry = map
                .entry(client_ip.clone())
                .or_insert_with(|| (0, std::time::Instant::now()));
            if entry.1.elapsed() >= WINDOW {
                *entry = (0, std::time::Instant::now());
            }
            entry.0 += 1;
        }
        state.store.record_audit(
            &payload.username,
            "admin.login_failed",
            "admin_session",
            Some("invalid credentials"),
            Some(&client_ip),
        );
        return admin_err(&Fault::unauthorized("invalid admin credentials"));
    }
    state.login_failures.lock().remove(&client_ip);

    match state
        .store
        .create_admin_session_async(&expected_user, 24)
        .await
    {
        Ok((raw_token, session)) => {
            state.store.record_audit(
                &session.username,
                "admin.login",
                "admin_session",
                None,
                Some(&client_ip),
            );
            let mut resp = (
                StatusCode::OK,
                Json(json!({
                    "authenticated": true,
                    "username": session.username,
                    "csrf_token": session.csrf_token,
                    "expires_at": session.expires_at,
                    "encryption_enabled": state.store.cipher().is_enabled(),
                })),
            )
                .into_response();
            let https = is_secure_request(&state.boot, peer, &headers);
            if let Some(cookie) = build_session_cookie(&raw_token, 86400, https) {
                resp.headers_mut().insert(header::SET_COOKIE, cookie);
            }
            resp
        }
        Err(e) => admin_err(&e),
    }
}

fn is_secure_request(
    boot: &rrouter_core::BootConfig,
    peer: Option<std::net::SocketAddr>,
    headers: &HeaderMap,
) -> bool {
    if let Some(explicit) = boot.cookie_secure {
        return explicit;
    }
    let from_trusted_proxy = peer
        .map(|p| is_trusted_proxy(p.ip(), &boot.trusted_proxies))
        .unwrap_or(false);
    if !from_trusted_proxy {
        return false;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .and_then(|raw| raw.split(',').next())
        .is_some_and(|first| first.trim().eq_ignore_ascii_case("https"))
}

pub async fn logout_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
) -> Response {
    let actor = verify_admin(&state.store, &headers, false)
        .await
        .map(|s| s.username)
        .unwrap_or_else(|_| "admin".to_string());
    if let Some(tok) = extract_cookie(&headers, ADMIN_COOKIE_NAME) {
        let _ = state.store.delete_admin_session(&tok);
    }
    let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
    state
        .store
        .record_audit(&actor, "admin.logout", "admin_session", None, Some(&ip));
    let https = is_secure_request(&state.boot, peer, &headers);
    let mut resp = (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, clear_session_cookie_with_secure(https));
    resp
}

pub async fn me_handler(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    match verify_admin(&state.store, &headers, false).await {
        Ok(session) => {
            let snap = state.store.snapshot();
            (
                StatusCode::OK,
                Json(json!({
                    "authenticated": true,
                    "username": session.username,
                    "csrf_token": session.csrf_token,
                    "expires_at": session.expires_at,
                    "encryption_enabled": state.store.cipher().is_enabled(),
                    "snapshot_version": snap.version,
                })),
            )
                .into_response()
        }
        Err(_) => (
            StatusCode::OK,
            Json(json!({
                "authenticated": false,
                "encryption_enabled": state.store.cipher().is_enabled(),
            })),
        )
            .into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct SinceQuery {
    pub since_hours: Option<i64>,
    pub limit: Option<usize>,
}

pub async fn summary_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SinceQuery>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state
        .store
        .query_usage_summary_async(q.since_hours.unwrap_or(24))
        .await
    {
        Ok(s) => (StatusCode::OK, Json(s)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn timeseries_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SinceQuery>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state
        .store
        .query_usage_timeseries_async(q.since_hours.unwrap_or(24))
        .await
    {
        Ok(s) => (StatusCode::OK, Json(s)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn tasks_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<SinceQuery>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state
        .store
        .query_task_groups_async(q.since_hours.unwrap_or(24), q.limit.unwrap_or(100))
        .await
    {
        Ok(s) => (StatusCode::OK, Json(s)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn logs_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<LogQuery>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state.store.query_logs_async(q).await {
        Ok(rows) => (StatusCode::OK, Json(rows)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn export_logs_csv_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<LogQuery>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state.store.export_logs_csv_async(q).await {
        Ok(csv) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"rrouter-logs.csv\"",
                ),
            ],
            csv,
        )
            .into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn audit_logs_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<AuditQuery>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state.store.query_audit_logs_async(q).await {
        Ok(rows) => (StatusCode::OK, Json(rows)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn logs_stream_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    let recent = state.store.recent_live_logs();
    let mut rx = state.store.subscribe_live_logs();
    let (tx, out_rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(128);

    tokio::spawn(async move {
        for entry in recent {
            if let Ok(data) = serde_json::to_string(&entry) {
                if tx
                    .send(Ok(Event::default().event("log").data(data)))
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        loop {
            tokio::select! {
                _ = tx.closed() => return,
                res = rx.recv() => {
                    match res {
                        Ok(entry) => {
                            if let Ok(data) = serde_json::to_string(&entry) {
                                if tx.send(Ok(Event::default().event("log").data(data))).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    let stream = tokio_stream::wrappers::ReceiverStream::new(out_rx);

    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keepalive"),
        )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct UpsertProviderPayload {
    pub provider: ProviderConfig,

    pub raw_secret: Option<String>,

    #[serde(default)]
    pub confirm_clear_keys: bool,
}

pub async fn list_providers_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    (StatusCode::OK, Json(state.store.list_providers())).into_response()
}

pub async fn providers_status_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    (
        StatusCode::OK,
        Json(state.routing.provider_health_statuses()),
    )
        .into_response()
}

pub async fn probe_provider_health_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state
        .routing
        .probe_provider_health(state.credentials.as_ref(), &id)
        .await
    {
        Ok(st) => (StatusCode::OK, Json(st)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn probe_all_providers_health_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let statuses = state
        .routing
        .probe_all_enabled_providers(state.credentials.as_ref())
        .await;
    (StatusCode::OK, Json(statuses)).into_response()
}

#[derive(Debug, Default, Deserialize)]
pub struct FetchModelsPayload {
    #[serde(default = "default_persist_true")]
    pub persist: bool,
}

fn default_persist_true() -> bool {
    true
}

pub async fn fetch_provider_models_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    payload: Option<Json<FetchModelsPayload>>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let persist = payload.map(|Json(p)| p.persist).unwrap_or(true);
    match state
        .routing
        .fetch_provider_models(state.credentials.as_ref(), &id, persist)
        .await
    {
        Ok(models) => (
            StatusCode::OK,
            Json(json!({ "provider_id": id, "models": models, "persisted": persist })),
        )
            .into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn upsert_provider_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    Json(payload): Json<UpsertProviderPayload>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state
        .store
        .upsert_provider_with_options_async(
            payload.provider,
            payload.raw_secret.as_deref(),
            payload.confirm_clear_keys,
        )
        .await
    {
        Ok(p) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state
                .store
                .record_audit(&session.username, "provider.upsert", &p.id, None, Some(&ip));
            (StatusCode::OK, Json(p)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn delete_provider_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.delete_provider_async(&id).await {
        Ok(deleted) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state
                .store
                .record_audit(&session.username, "provider.delete", &id, None, Some(&ip));
            (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Serialize)]
pub struct ProviderKeyView {
    #[serde(flatten)]
    pub record: ProviderKeyRecord,
    pub effective_status: String,
    pub in_cooldown: bool,
    pub cooldown_remaining_secs: u64,
    pub total_picks: u64,
    pub spent_usd: f64,
    pub quota_exceeded: bool,
}

pub async fn list_provider_keys_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    let snap = state.store.snapshot();
    if !snap.providers.contains_key(&id) {
        return admin_err(&Fault::not_found(format!("provider `{id}` not found")));
    }
    let runtime = state.routing.key_pools().runtime_statuses(&snap, &id);
    let keys: Vec<ProviderKeyView> = state
        .store
        .list_provider_keys(&id)
        .into_iter()
        .map(|rec| {
            let rt = runtime.get(&rec.id).cloned().unwrap_or_default();
            let spent_usd = state.budget.provider_key_spend(&rec.id);
            let quota_exceeded = state.budget.is_provider_key_over_quota(&rec);
            let effective_status = if rec.status == ProviderKeyStatus::Active && quota_exceeded {
                "quota_exceeded".to_string()
            } else if rec.status == ProviderKeyStatus::Active && rt.in_cooldown {
                "cooldown".to_string()
            } else {
                rec.status.as_str().to_string()
            };
            ProviderKeyView {
                record: rec,
                effective_status,
                in_cooldown: rt.in_cooldown,
                cooldown_remaining_secs: rt.cooldown_remaining_secs,
                total_picks: rt.total_picks,
                spent_usd,
                quota_exceeded,
            }
        })
        .collect();
    (StatusCode::OK, Json(keys)).into_response()
}

#[derive(Debug, Deserialize)]
pub struct BulkPreviewPayload {
    pub input: String,
}

pub async fn preview_provider_keys_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<BulkPreviewPayload>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state.store.preview_bulk_provider_keys(&id, &payload.input) {
        Ok(preview) => (StatusCode::OK, Json(preview)).into_response(),
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Deserialize)]
pub struct BulkImportPayload {
    pub input: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_one")]
    pub weight: u32,
    #[serde(default)]
    pub rpm_limit: u32,
    #[serde(default)]
    pub tpm_limit: u64,
    #[serde(default)]
    pub quota_limit_usd: Option<f64>,
}

fn default_one() -> u32 {
    1
}

pub async fn import_provider_keys_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<BulkImportPayload>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    let opts = BulkKeyImportOptions {
        priority: payload.priority,
        weight: payload.weight.max(1),
        rpm_limit: payload.rpm_limit,
        tpm_limit: payload.tpm_limit,
        quota_limit_usd: payload.quota_limit_usd,
    };
    match state
        .store
        .import_bulk_provider_keys_async(&id, &payload.input, opts)
        .await
    {
        Ok(res) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state.store.record_audit(
                &session.username,
                "provider_keys.import",
                &id,
                Some(&format!("imported={}", res.imported)),
                Some(&ip),
            );
            (StatusCode::OK, Json(res)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Deserialize)]
pub struct BulkKeyActionPayload {
    pub key_ids: Vec<String>,
    pub action: String,
    #[serde(default)]
    pub reason: Option<String>,
}

pub async fn bulk_provider_keys_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<BulkKeyActionPayload>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match payload.action.as_str() {
        "clear_cooldown" => {
            state
                .routing
                .key_pools()
                .clear_cooldowns(&id, &payload.key_ids);
            (
                StatusCode::OK,
                Json(json!({ "affected": payload.key_ids.len() })),
            )
                .into_response()
        }
        "enable" => {
            match state
                .store
                .bulk_provider_key_action_async(&id, &payload.key_ids, BulkKeyAction::Enable)
                .await
            {
                Ok(n) => {
                    state
                        .routing
                        .key_pools()
                        .clear_cooldowns(&id, &payload.key_ids);
                    (StatusCode::OK, Json(json!({ "affected": n }))).into_response()
                }
                Err(e) => admin_err(&e),
            }
        }
        "disable" => {
            let act = BulkKeyAction::Disable {
                reason: payload.reason,
            };
            match state
                .store
                .bulk_provider_key_action_async(&id, &payload.key_ids, act)
                .await
            {
                Ok(n) => (StatusCode::OK, Json(json!({ "affected": n }))).into_response(),
                Err(e) => admin_err(&e),
            }
        }
        "delete" => match state
            .store
            .bulk_provider_key_action_async(&id, &payload.key_ids, BulkKeyAction::Delete)
            .await
        {
            Ok(n) => (StatusCode::OK, Json(json!({ "affected": n }))).into_response(),
            Err(e) => admin_err(&e),
        },
        other => admin_err(&Fault::bad_request(format!(
            "unsupported bulk action `{other}` (expected enable, disable, delete, or clear_cooldown)"
        ))),
    }
}

pub async fn update_provider_key_handler(
    State(state): State<Arc<AppState>>,
    Path((provider_id, key_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(patch): Json<ProviderKeyPatch>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let Some(existing) = state.store.get_provider_key(&key_id) else {
        return admin_err(&Fault::not_found("provider key not found"));
    };
    if existing.provider_id != provider_id {
        return admin_err(&Fault::not_found("provider key not found on this provider"));
    }
    let reenabled = patch.status == Some(ProviderKeyStatus::Active);
    match state.store.update_provider_key_async(&key_id, patch).await {
        Ok(updated) => {
            if reenabled {
                state
                    .routing
                    .key_pools()
                    .clear_cooldowns(&provider_id, &[key_id]);
            }
            (StatusCode::OK, Json(updated)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn delete_provider_key_handler(
    State(state): State<Arc<AppState>>,
    Path((provider_id, key_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let Some(existing) = state.store.get_provider_key(&key_id) else {
        return admin_err(&Fault::not_found("provider key not found"));
    };
    if existing.provider_id != provider_id {
        return admin_err(&Fault::not_found("provider key not found on this provider"));
    }
    match state.store.delete_provider_key_async(&key_id).await {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct TestKeyPayload {
    #[serde(default)]
    pub model: Option<String>,
}

pub async fn test_single_provider_key_handler(
    State(state): State<Arc<AppState>>,
    Path((provider_id, key_id)): Path<(String, String)>,
    headers: HeaderMap,
    payload: Option<Json<TestKeyPayload>>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let snap = state.store.snapshot();
    let Some(provider) = snap.providers.get(&provider_id).cloned() else {
        return admin_err(&Fault::not_found(format!(
            "provider `{provider_id}` not found"
        )));
    };
    let Some(key) = state
        .store
        .get_provider_key(&key_id)
        .filter(|k| k.provider_id == provider_id)
    else {
        return admin_err(&Fault::not_found("provider key not found"));
    };
    let model_opt = payload.and_then(|Json(p)| p.model);
    let res = test_provider_key_connection(
        &state.store,
        &state.upstream,
        &provider,
        &key,
        model_opt.as_deref(),
    )
    .await;
    (StatusCode::OK, Json(res)).into_response()
}

pub async fn test_all_provider_keys_handler(
    State(state): State<Arc<AppState>>,
    Path(provider_id): Path<String>,
    headers: HeaderMap,
    payload: Option<Json<TestKeyPayload>>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let snap = state.store.snapshot();
    let Some(provider) = snap.providers.get(&provider_id).cloned() else {
        return admin_err(&Fault::not_found(format!(
            "provider `{provider_id}` not found"
        )));
    };
    let keys = state.store.list_provider_keys(&provider_id);
    let model_opt = payload.and_then(|Json(p)| p.model);
    let mut results = Vec::with_capacity(keys.len());
    for key in &keys {
        results.push(
            test_provider_key_connection(
                &state.store,
                &state.upstream,
                &provider,
                key,
                model_opt.as_deref(),
            )
            .await,
        );
    }
    (StatusCode::OK, Json(results)).into_response()
}

#[derive(Debug, Serialize)]
pub struct RouteWithWarnings {
    pub route: RouteConfig,
    pub vision_warnings: Vec<rrouter_plugins::VisionPrivacyWarning>,
}

pub async fn list_routes_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    let routes: Vec<RouteWithWarnings> = state
        .store
        .list_routes()
        .into_iter()
        .map(|route| {
            let vision_warnings = route_vision_warnings(&state.store, &route);
            RouteWithWarnings {
                route,
                vision_warnings,
            }
        })
        .collect();
    (StatusCode::OK, Json(routes)).into_response()
}

pub async fn upsert_route_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    Json(route): Json<RouteConfig>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.upsert_route_async(route).await {
        Ok(r) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state
                .store
                .record_audit(&session.username, "route.upsert", &r.name, None, Some(&ip));
            let vision_warnings = route_vision_warnings(&state.store, &r);
            (
                StatusCode::OK,
                Json(RouteWithWarnings {
                    route: r,
                    vision_warnings,
                }),
            )
                .into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn delete_route_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.delete_route_async(&name).await {
        Ok(deleted) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state
                .store
                .record_audit(&session.username, "route.delete", &name, None, Some(&ip));
            (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Deserialize)]
pub struct SimulateRoutePayload {
    pub model: String,
    #[serde(default)]
    pub key_id: Option<String>,
    #[serde(default)]
    pub has_images: bool,
    #[serde(default)]
    pub session_id: Option<String>,
}

pub async fn simulate_route_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<SimulateRoutePayload>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let snap = state.store.snapshot();
    let profile = payload.key_id.as_ref().and_then(|kid| {
        snap.keys_by_hash
            .values()
            .find(|r| &r.id == kid)
            .map(|r| r.profile.clone())
    });
    match state.routing.simulate_route(
        &payload.model,
        profile.as_ref(),
        payload.has_images,
        payload.session_id.as_deref(),
    ) {
        Ok(sim) => (StatusCode::OK, Json(sim)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn clear_cache_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    state.exact_cache.clear();
    (StatusCode::OK, Json(json!({ "cleared": true }))).into_response()
}

pub async fn list_keys_handler(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    (StatusCode::OK, Json(state.store.list_client_keys())).into_response()
}

pub async fn create_key_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    Json(profile): Json<KeyProfile>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.create_client_key_async(profile).await {
        Ok(created) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state.store.record_audit(
                &session.username,
                "client_key.create",
                &created.record.id,
                Some(&created.record.profile.name),
                Some(&ip),
            );
            (StatusCode::CREATED, Json(created)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn update_key_profile_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(profile): Json<KeyProfile>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.update_key_profile_async(&id, profile).await {
        Ok(p) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state
                .store
                .record_audit(&session.username, "client_key.update", &id, None, Some(&ip));
            (StatusCode::OK, Json(p)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn revoke_key_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.revoke_client_key_async(&id).await {
        Ok(revoked) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state
                .store
                .record_audit(&session.username, "client_key.revoke", &id, None, Some(&ip));
            (StatusCode::OK, Json(json!({ "revoked": revoked }))).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn list_key_budgets_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    let snap = state.store.snapshot();
    (
        StatusCode::OK,
        Json(state.budget.client_budget_statuses(&snap)),
    )
        .into_response()
}

#[derive(Debug, Default, Deserialize)]
pub struct BulkCreateKeysPayload {
    #[serde(default)]
    pub profiles: Vec<KeyProfile>,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub name_prefix: Option<String>,
    #[serde(default)]
    pub template: Option<KeyProfile>,
}

pub async fn bulk_create_keys_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<BulkCreateKeysPayload>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let profiles = if !payload.profiles.is_empty() {
        if payload.profiles.len() > 500 {
            return admin_err(&Fault::bad_request(
                "bulk create profiles cannot exceed 500 keys per request",
            ));
        }
        payload.profiles
    } else if payload.count > 0 {
        if payload.count > 500 {
            return admin_err(&Fault::bad_request(
                "bulk create count cannot exceed 500 keys per request",
            ));
        }
        let prefix = payload
            .name_prefix
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("client");
        let base = payload.template.unwrap_or_default();
        (1..=payload.count)
            .map(|i| {
                let mut p = base.clone();
                p.name = format!("{prefix}-{i}");
                p
            })
            .collect()
    } else {
        return admin_err(&Fault::bad_request(
            "provide `profiles` array or `count` > 0",
        ));
    };

    match state.store.bulk_create_client_keys_async(profiles).await {
        Ok(created) => (StatusCode::CREATED, Json(created)).into_response(),
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Deserialize)]
pub struct BulkRevokeKeysPayload {
    pub key_ids: Vec<String>,
}

pub async fn bulk_revoke_keys_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<BulkRevokeKeysPayload>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state
        .store
        .bulk_revoke_client_keys_async(&payload.key_ids)
        .await
    {
        Ok(revoked) => (StatusCode::OK, Json(json!({ "revoked": revoked }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn list_prices_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    (StatusCode::OK, Json(state.store.list_prices())).into_response()
}

pub async fn upsert_price_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(price): Json<ModelPrice>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state.store.upsert_price_async(price).await {
        Ok(p) => (StatusCode::OK, Json(p)).into_response(),
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Deserialize)]
pub struct ProviderModelQuery {
    pub provider_id: String,
    pub model: String,
}

pub async fn delete_price_handler(
    State(state): State<Arc<AppState>>,
    Path((provider_id, model)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let clean_model = model.trim_start_matches('/');
    match state
        .store
        .delete_price_async(&format!("{provider_id}/{clean_model}"))
        .await
    {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn delete_price_query_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ProviderModelQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state
        .store
        .delete_price_async(&format!("{}/{}", q.provider_id, q.model))
        .await
    {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn list_flags_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    (StatusCode::OK, Json(state.store.list_model_flags())).into_response()
}

pub async fn upsert_flags_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(flags): Json<ModelFlags>,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state.store.upsert_model_flags_async(flags).await {
        Ok(f) => (StatusCode::OK, Json(f)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn delete_flags_handler(
    State(state): State<Arc<AppState>>,
    Path((provider_id, model)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    let clean_model = model.trim_start_matches('/');
    match state
        .store
        .delete_model_flags_async(&format!("{provider_id}/{clean_model}"))
        .await
    {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn delete_flags_query_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ProviderModelQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state
        .store
        .delete_model_flags_async(&format!("{}/{}", q.provider_id, q.model))
        .await
    {
        Ok(deleted) => (StatusCode::OK, Json(json!({ "deleted": deleted }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn export_toml_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state.store.export_toml() {
        Ok(text) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/toml; charset=utf-8")],
            text,
        )
            .into_response(),
        Err(e) => admin_err(&e),
    }
}

#[derive(Debug, Deserialize)]
pub struct ImportTomlPayload {
    pub toml: String,
}

pub async fn import_toml_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    Json(payload): Json<ImportTomlPayload>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.import_toml_async(&payload.toml).await {
        Ok(imported) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state.store.record_audit(
                &session.username,
                "config.import_toml",
                "config",
                None,
                Some(&ip),
            );
            (
                StatusCode::OK,
                Json(json!({
                    "providers": imported.providers.len(),
                    "routes": imported.routes.len(),
                    "prices": imported.prices.len(),
                    "model_flags": imported.model_flags.len(),
                })),
            )
                .into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn get_alerts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, false).await {
        return admin_err(&e);
    }
    match state.store.get_alert_config_view_async().await {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn put_alerts_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    Json(cfg): Json<AlertConfig>,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.set_alert_config_async(cfg).await {
        Ok(view) => {
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state.store.record_audit(
                &session.username,
                "alerts.update",
                "settings.alerts",
                None,
                Some(&ip),
            );
            (StatusCode::OK, Json(view)).into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn test_alerts_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = verify_admin(&state.store, &headers, true).await {
        return admin_err(&e);
    }
    match state.alerts.send_test().await {
        Ok(()) => (StatusCode::OK, Json(json!({ "sent": true }))).into_response(),
        Err(e) => admin_err(&e),
    }
}

pub async fn backup_db_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
) -> Response {
    let session = match verify_admin(&state.store, &headers, false).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    match state.store.backup_to_temp_file_async().await {
        Ok(tmp_file) => {
            let file_len = tmp_file.len();
            let file = match tokio::fs::File::open(tmp_file.path()).await {
                Ok(f) => f,
                Err(e) => {
                    return admin_err(
                        &Fault::internal("failed to open generated backup")
                            .with_internal(e.to_string()),
                    );
                }
            };
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state.store.record_audit(
                &session.username,
                "db.backup",
                "sqlite",
                Some(&format!("bytes={file_len}")),
                Some(&ip),
            );
            let stream = futures_util::stream::unfold(
                (file, tmp_file, vec![0u8; 64 * 1024]),
                |(mut f, guard, mut buf)| async move {
                    use tokio::io::AsyncReadExt;
                    match f.read(&mut buf).await {
                        Ok(0) => None,
                        Ok(n) => {
                            let chunk = Bytes::copy_from_slice(&buf[..n]);
                            Some((Ok::<Bytes, std::io::Error>(chunk), (f, guard, buf)))
                        }
                        Err(e) => Some((Err(e), (f, guard, buf))),
                    }
                },
            );
            let mut resp = Response::new(axum::body::Body::from_stream(stream));
            *resp.status_mut() = StatusCode::OK;
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/octet-stream"),
            );
            resp.headers_mut().insert(
                header::CONTENT_DISPOSITION,
                header::HeaderValue::from_static("attachment; filename=\"rrouter-backup.db\""),
            );
            if let Ok(cl) = header::HeaderValue::from_str(&file_len.to_string()) {
                resp.headers_mut().insert(header::CONTENT_LENGTH, cl);
            }
            resp
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn restore_db_handler(
    State(state): State<Arc<AppState>>,
    PeerAddr(peer): PeerAddr,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let session = match verify_admin(&state.store, &headers, true).await {
        Ok(s) => s,
        Err(e) => return admin_err(&e),
    };
    let len = body.len();
    match state.store.restore_from_bytes_async(body.to_vec()).await {
        Ok(()) => {
            state.budget.reload_from_store(&state.store);
            state.exact_cache.clear();
            state.routing.key_pools().reset();
            let ip = extract_client_ip(&headers, peer, &state.boot.trusted_proxies);
            state.store.record_audit(
                &session.username,
                "db.restore",
                "sqlite",
                Some(&format!("bytes={len}")),
                Some(&ip),
            );
            (
                StatusCode::OK,
                Json(json!({
                    "restored": true,
                    "snapshot_version": state.store.snapshot().version,
                })),
            )
                .into_response()
        }
        Err(e) => admin_err(&e),
    }
}

pub async fn root_redirect() -> Redirect {
    Redirect::temporary("/ui/")
}

pub async fn ui_static_handler(uri: Uri) -> Response {
    let raw = uri.path().trim_start_matches("/ui").trim_start_matches('/');
    let path = if raw.is_empty() { "index.html" } else { raw };

    let asset = UiAssets::get(path).or_else(|| UiAssets::get("index.html"));
    match asset {
        Some(file) => {
            let mime = mime_guess::from_path(path).first_or_octet_stream();
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, mime.as_ref().to_string())],
                file.data.into_owned(),
            )
                .into_response()
        }
        None => (StatusCode::NOT_FOUND, "UI assets not built").into_response(),
    }
}
