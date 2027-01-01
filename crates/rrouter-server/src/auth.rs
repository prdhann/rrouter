use axum::http::{HeaderMap, HeaderValue, StatusCode};
use rrouter_core::{BootConfig, Fault, GatewayResult, KeyProfile};
use rrouter_store::{constant_time_eq, AdminSession, GatewayStore};
use std::net::SocketAddr;

pub const ADMIN_COOKIE_NAME: &str = "rrouter_session";

pub fn is_loopback_bind(bind: &str) -> bool {
    if let Ok(addr) = bind.parse::<SocketAddr>() {
        return addr.ip().is_loopback();
    }
    bind.starts_with("localhost:") || bind.starts_with("127.0.0.1:") || bind.starts_with("[::1]:")
}

pub fn enforce_public_bind_policy(boot: &BootConfig, store: &GatewayStore) -> GatewayResult<()> {
    let snap = store.snapshot();
    if !is_loopback_bind(&boot.bind) && snap.active_key_count == 0 {
        tracing::warn!(
            bind = %boot.bind,
            "binding to non-loopback address with 0 active client keys; /v1/* requests will fail-closed with 401 until a client key is created via Admin UI or `rrouter key create --name <name>`"
        );
    }
    Ok(())
}

pub fn enforce_admin_password_policy(boot: &BootConfig) -> GatewayResult<()> {
    let configured = std::env::var("RROUTER_ADMIN_PASSWORD").ok();
    enforce_admin_password_policy_with(boot, configured.as_deref())
}

pub fn enforce_admin_password_policy_with(
    boot: &BootConfig,
    configured_password: Option<&str>,
) -> GatewayResult<()> {
    let strong = configured_password
        .map(str::trim)
        .is_some_and(|p| p.len() >= 8 && p != "rrouter-admin");

    if strong {
        return Ok(());
    }

    if boot.insecure_dev && is_loopback_bind(&boot.bind) {
        tracing::warn!(
            bind = %boot.bind,
            "starting in --insecure-dev mode with default/weak admin password on loopback; DO NOT expose to untrusted networks"
        );
        return Ok(());
    }

    Err(Fault::new(
        rrouter_core::FaultKind::Gateway,
        StatusCode::INTERNAL_SERVER_ERROR,
        "admin_password_required",
        format!(
            "refusing to bind `{}` without a strong RROUTER_ADMIN_PASSWORD (min 8 characters, not `rrouter-admin`); set RROUTER_ADMIN_PASSWORD or pass `--insecure-dev` for local loopback development",
            boot.bind
        ),
    ))
}

pub fn extract_client_key(headers: &HeaderMap, query_key: Option<&str>) -> Option<String> {
    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        let trimmed = auth.trim();
        if let Some(token) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            if !token.trim().is_empty() {
                return Some(token.trim().to_string());
            }
        }
    }
    if let Some(k) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        if !k.trim().is_empty() {
            return Some(k.trim().to_string());
        }
    }
    if let Some(k) = headers.get("x-goog-api-key").and_then(|v| v.to_str().ok()) {
        if !k.trim().is_empty() {
            return Some(k.trim().to_string());
        }
    }
    if let Some(k) = query_key {
        if !k.trim().is_empty() {
            return Some(k.trim().to_string());
        }
    }
    None
}

pub fn authenticate_client(
    boot: &BootConfig,
    store: &GatewayStore,
    headers: &HeaderMap,
    query_key: Option<&str>,
) -> GatewayResult<Option<KeyProfile>> {
    if let Some(raw) = extract_client_key(headers, query_key) {
        return match store.verify_client_key_checked(&raw) {
            Ok(prof) => Ok(Some(prof)),
            Err("expired") => Err(Fault::unauthorized("client API key has expired")),
            Err(_) => Err(Fault::unauthorized("invalid or revoked client API key")),
        };
    }

    if boot.allow_unauthenticated_local && is_loopback_bind(&boot.bind) {
        return Ok(None);
    }

    Err(Fault::unauthorized("missing client API key"))
}

pub fn extract_session_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-session-id")
        .or_else(|| headers.get("x-rrouter-session"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(128).collect())
}

pub fn admin_credentials() -> (String, String) {
    let user = std::env::var("RROUTER_ADMIN_USER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "admin".to_string());
    let pass = std::env::var("RROUTER_ADMIN_PASSWORD")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "rrouter-admin".to_string());
    (user, pass)
}

pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get("cookie")?.to_str().ok()?;
    for part in raw.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            if k.trim() == name {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub async fn verify_admin(
    store: &GatewayStore,
    headers: &HeaderMap,
    require_csrf: bool,
) -> GatewayResult<AdminSession> {
    let token = extract_cookie(headers, ADMIN_COOKIE_NAME)
        .ok_or_else(|| Fault::unauthorized("admin login required"))?;
    let session = store
        .verify_admin_session_async(&token)
        .await?
        .ok_or_else(|| Fault::unauthorized("admin session expired or invalid"))?;

    if require_csrf {
        let provided = headers
            .get("x-csrf-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !constant_time_eq(&session.csrf_token, provided) {
            return Err(Fault::forbidden("invalid or missing CSRF token"));
        }
    }
    Ok(session)
}

pub fn build_session_cookie(
    raw_token: &str,
    max_age_secs: i64,
    secure: bool,
) -> Option<HeaderValue> {
    let secure = if secure { "; Secure" } else { "" };
    let val = format!(
        "{ADMIN_COOKIE_NAME}={raw_token}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age_secs}{secure}"
    );
    HeaderValue::from_str(&val).ok()
}

pub fn clear_session_cookie() -> HeaderValue {
    clear_session_cookie_with_secure(false)
}

pub fn clear_session_cookie_with_secure(secure: bool) -> HeaderValue {
    if secure {
        HeaderValue::from_static(
            "rrouter_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0; Secure",
        )
    } else {
        HeaderValue::from_static("rrouter_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0")
    }
}
