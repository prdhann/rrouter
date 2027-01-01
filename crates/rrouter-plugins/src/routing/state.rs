use super::{ProviderHealthStatus, ResolvedRoute, RoutingEngine};
use parking_lot::RwLock;
use rrouter_core::{
    ApiFormat, ConfigSnapshot, CredentialSource, Fault, GatewayResult, KeyProfile, ProviderConfig,
    RouteTarget,
};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::key_runtime::{classify_auth_failure, AuthFailureClass};

#[derive(Debug, Clone, Default)]
pub(crate) struct ProviderHealthInternal {
    consecutive_failures: u32,
    total_requests: u64,
    total_failures: u64,
    cooldown_until: Option<Instant>,
    misconfigured: bool,
    ewma_ttfb_ms: Option<f64>,
    last_error: Option<String>,
}

#[derive(Debug)]
pub struct KeyRateLimiter {
    windows: RwLock<HashMap<String, VecDeque<Instant>>>,
    semaphores: RwLock<HashMap<String, (u32, Arc<Semaphore>)>>,
}

impl Default for KeyRateLimiter {
    fn default() -> Self {
        Self {
            windows: RwLock::new(HashMap::new()),
            semaphores: RwLock::new(HashMap::new()),
        }
    }
}

impl KeyRateLimiter {
    pub fn check_and_acquire(
        &self,
        profile: &KeyProfile,
    ) -> GatewayResult<Option<OwnedSemaphorePermit>> {
        if profile.rpm_limit > 0 {
            let now = Instant::now();
            let cutoff = now - Duration::from_secs(60);
            let mut map = self.windows.write();

            if map.len() > 2048 && !map.contains_key(&profile.key_id) {
                map.retain(|_, q| q.back().is_some_and(|t| *t > cutoff));
            }
            let q = map.entry(profile.key_id.clone()).or_default();
            while q.front().is_some_and(|t| *t <= cutoff) {
                q.pop_front();
            }
            if q.len() >= profile.rpm_limit as usize {
                let retry_after = q
                    .front()
                    .map(|oldest| {
                        Duration::from_secs(60).saturating_sub(now.duration_since(*oldest))
                    })
                    .unwrap_or(Duration::from_secs(1));
                return Err(Fault::rate_limited(
                    format!(
                        "key `{}` exceeded rate limit ({} requests/min)",
                        profile.name, profile.rpm_limit
                    ),
                    Some(retry_after),
                ));
            }
            q.push_back(now);
        }

        if profile.max_concurrency > 0 {
            let sem = {
                let mut sems = self.semaphores.write();
                let entry = sems.entry(profile.key_id.clone()).or_insert_with(|| {
                    (
                        profile.max_concurrency,
                        Arc::new(Semaphore::new(profile.max_concurrency as usize)),
                    )
                });
                if entry.0 != profile.max_concurrency {
                    *entry = (
                        profile.max_concurrency,
                        Arc::new(Semaphore::new(profile.max_concurrency as usize)),
                    );
                }
                entry.1.clone()
            };
            let permit = sem.try_acquire_owned().map_err(|_| {
                Fault::rate_limited(
                    format!(
                        "key `{}` exceeded max concurrency ({})",
                        profile.name, profile.max_concurrency
                    ),
                    Some(Duration::from_secs(1)),
                )
            })?;
            return Ok(Some(permit));
        }

        Ok(None)
    }
}

pub(super) const MAX_STICKY_SESSIONS: usize = 4096;
const MIN_STICKY_TTL_SECS: u64 = 10;
const MAX_STICKY_TTL_SECS: u64 = 86_400;

#[derive(Debug, Clone)]
struct StickyEntry {
    target: RouteTarget,
    expires_at: Instant,
    last_access: u64,
}

#[derive(Debug)]
pub(crate) struct StickySessionMap {
    max_entries: usize,
    seq: u64,
    entries: HashMap<String, StickyEntry>,
}

impl Default for StickySessionMap {
    fn default() -> Self {
        Self::new(MAX_STICKY_SESSIONS)
    }
}

impl StickySessionMap {
    pub(super) fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            seq: 0,
            entries: HashMap::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn get(&mut self, key: &str, now: Instant) -> Option<RouteTarget> {
        let expired = self.entries.get(key).is_some_and(|e| e.expires_at <= now);
        if expired {
            self.entries.remove(key);
            return None;
        }
        let seq = self.seq.wrapping_add(1);
        self.seq = seq;
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_access = seq;
            return Some(entry.target.clone());
        }
        None
    }

    pub(super) fn insert(
        &mut self,
        key: String,
        target: RouteTarget,
        expires_at: Instant,
        now: Instant,
    ) {
        if !self.entries.contains_key(&key) && self.entries.len() >= self.max_entries {
            self.entries.retain(|_, e| e.expires_at > now);
            if self.entries.len() >= self.max_entries {
                let target_evictions = (self.max_entries / 10).max(1);
                let mut by_age: Vec<(u64, String)> = self
                    .entries
                    .iter()
                    .map(|(k, e)| (e.last_access, k.clone()))
                    .collect();
                by_age.sort_unstable_by_key(|(acc, _)| *acc);
                for (_, old_key) in by_age.into_iter().take(target_evictions) {
                    self.entries.remove(&old_key);
                }
            }
        }
        let seq = self.seq.wrapping_add(1);
        self.seq = seq;
        self.entries.insert(
            key,
            StickyEntry {
                target,
                expires_at,
                last_access: seq,
            },
        );
    }
}

impl RoutingEngine {
    pub fn record_success(&self, provider_id: &str, ttfb_ms: u64) {
        let mut map = self.health.write();
        let entry = map.entry(provider_id.to_string()).or_default();
        entry.total_requests += 1;
        entry.consecutive_failures = 0;
        entry.cooldown_until = None;
        entry.misconfigured = false;
        entry.last_error = None;
        let sample = ttfb_ms as f64;
        entry.ewma_ttfb_ms = Some(match entry.ewma_ttfb_ms {
            Some(prev) => prev * 0.7 + sample * 0.3,
            None => sample,
        });
    }

    pub fn record_failure(&self, provider_id: &str, fault: &Fault) {
        if fault.code == "vision_adapter_failed" {
            return;
        }
        let mut map = self.health.write();
        let entry = map.entry(provider_id.to_string()).or_default();
        entry.total_requests += 1;
        entry.total_failures += 1;
        entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
        entry.last_error = Some(fault.message.clone());

        if fault.is_provider_misconfigured() {
            match classify_auth_failure(fault.status.as_u16(), &fault.message) {
                AuthFailureClass::InvalidKey => {
                    entry.misconfigured = true;
                    entry.cooldown_until = Some(Instant::now() + Duration::from_secs(120));
                }
                AuthFailureClass::RegionRestricted | AuthFailureClass::TemporaryForbidden => {
                    entry.cooldown_until = Some(Instant::now() + Duration::from_secs(60));
                }
                AuthFailureClass::ModelAccessDenied => {}
            }
        } else if fault.triggers_cooldown() {
            let secs = fault
                .retry_after
                .map(|d| d.as_secs())
                .unwrap_or(30)
                .clamp(5, 300);
            entry.cooldown_until = Some(Instant::now() + Duration::from_secs(secs));
        } else if entry.consecutive_failures >= 3 {
            let secs = (15u64 * (1u64 << (entry.consecutive_failures - 3).min(3))).min(120);
            entry.cooldown_until = Some(Instant::now() + Duration::from_secs(secs));
        }
    }

    pub fn is_cooled_down(&self, provider_id: &str) -> bool {
        let map = self.health.read();
        map.get(provider_id)
            .and_then(|s| s.cooldown_until)
            .is_some_and(|until| Instant::now() < until)
    }

    pub fn ewma_ttfb_ms(&self, provider_id: &str) -> Option<f64> {
        self.health
            .read()
            .get(provider_id)
            .and_then(|s| s.ewma_ttfb_ms)
    }

    pub fn provider_health_statuses(&self) -> Vec<ProviderHealthStatus> {
        let snap = self.store.snapshot();
        let map = self.health.read();
        let now = Instant::now();
        let mut out = Vec::new();
        for p in snap.providers.values() {
            let st = map.get(&p.id).cloned().unwrap_or_default();
            let cd = st
                .cooldown_until
                .filter(|u| *u > now)
                .map(|u| u.duration_since(now).as_secs())
                .unwrap_or(0);
            out.push(ProviderHealthStatus {
                provider_id: p.id.clone(),
                healthy: p.enabled && cd == 0 && !st.misconfigured,
                misconfigured: st.misconfigured,
                cooldown_remaining_secs: cd,
                consecutive_failures: st.consecutive_failures,
                total_requests: st.total_requests,
                total_failures: st.total_failures,
                ewma_ttfb_ms: st.ewma_ttfb_ms,
                last_error: st.last_error,
            });
        }
        out.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
        out
    }

    async fn resolve_non_consuming_headers(
        &self,
        credentials: &dyn CredentialSource,
        snap: &ConfigSnapshot,
        provider: &ProviderConfig,
    ) -> GatewayResult<HashMap<String, String>> {
        if !provider.secret_ref.trim().is_empty() {
            return credentials
                .resolve_headers_with_ref(provider, Some(provider.secret_ref.as_str()))
                .await;
        }
        if let Some(keys) = snap.provider_keys.get(&provider.id) {
            if !keys.is_empty() {
                if let Some(active) = keys
                    .iter()
                    .find(|k| k.status == rrouter_core::ProviderKeyStatus::Active)
                {
                    return credentials
                        .resolve_headers_with_ref(provider, Some(active.secret_ref.as_str()))
                        .await;
                }
                return Err(Fault::provider_status(
                    http::StatusCode::TOO_MANY_REQUESTS,
                    format!("all API keys for provider `{}` are disabled", provider.id),
                ));
            }
        }
        Ok(HashMap::new())
    }

    pub async fn probe_provider_health(
        &self,
        credentials: &dyn CredentialSource,
        provider_id: &str,
    ) -> GatewayResult<ProviderHealthStatus> {
        let snap = self.store.snapshot();
        let provider = snap
            .providers
            .get(provider_id)
            .cloned()
            .ok_or_else(|| Fault::not_found(format!("provider `{provider_id}` not found")))?;

        let mut auth = self
            .resolve_non_consuming_headers(credentials, &snap, &provider)
            .await?;
        if provider.format == ApiFormat::Anthropic {
            auth.entry("anthropic-version".to_string())
                .or_insert_with(|| "2023-06-01".to_string());
        }
        let path = if provider.format == ApiFormat::Gemini {
            "/v1beta/models"
        } else {
            "/v1/models"
        };

        match self
            .upstream
            .send_json(&provider, http::Method::GET, path, None, &auth)
            .await
        {
            Ok(up) => {
                self.record_success(&provider.id, up.latency_ms);
            }
            Err(fault) if fault.status.as_u16() == 404 || fault.status.as_u16() == 405 => {
                self.record_success(&provider.id, 10);
            }
            Err(fault) => {
                self.record_failure(&provider.id, &fault);
            }
        }

        self.provider_health_statuses()
            .into_iter()
            .find(|s| s.provider_id == provider_id)
            .ok_or_else(|| Fault::not_found("provider disappeared during health check"))
    }

    pub async fn probe_all_enabled_providers(
        &self,
        credentials: &dyn CredentialSource,
    ) -> Vec<ProviderHealthStatus> {
        let ids: Vec<String> = self
            .store
            .snapshot()
            .providers
            .values()
            .filter(|p| p.enabled)
            .map(|p| p.id.clone())
            .collect();
        for id in ids {
            let _ = self.probe_provider_health(credentials, &id).await;
        }
        self.provider_health_statuses()
    }

    pub async fn fetch_provider_models(
        &self,
        credentials: &dyn CredentialSource,
        provider_id: &str,
        persist: bool,
    ) -> GatewayResult<Vec<String>> {
        let snap = self.store.snapshot();
        let provider = snap
            .providers
            .get(provider_id)
            .cloned()
            .ok_or_else(|| Fault::not_found(format!("provider `{provider_id}` not found")))?;

        let mut auth = self
            .resolve_non_consuming_headers(credentials, &snap, &provider)
            .await?;
        if provider.format == ApiFormat::Anthropic {
            auth.entry("anthropic-version".to_string())
                .or_insert_with(|| "2023-06-01".to_string());
        }
        let path = if provider.format == ApiFormat::Gemini {
            "/v1beta/models"
        } else {
            "/v1/models"
        };

        let up = self
            .upstream
            .send_json(&provider, http::Method::GET, path, None, &auth)
            .await?;
        self.record_success(&provider.id, up.latency_ms);

        let mut models = Vec::new();
        if let Some(arr) = up.body.get("data").and_then(serde_json::Value::as_array) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(serde_json::Value::as_str) {
                    if !id.trim().is_empty() {
                        models.push(id.trim().to_string());
                    }
                }
            }
        } else if let Some(arr) = up.body.get("models").and_then(serde_json::Value::as_array) {
            for item in arr {
                if let Some(name) = item.get("name").and_then(serde_json::Value::as_str) {
                    let clean = name.trim().strip_prefix("models/").unwrap_or(name.trim());
                    if !clean.is_empty() {
                        models.push(clean.to_string());
                    }
                }
            }
        }
        models.sort();
        models.dedup();

        if persist && !models.is_empty() {
            let _ = self
                .store
                .update_provider_models_async(provider_id, models.clone())
                .await?;
        }
        Ok(models)
    }

    pub(super) fn record_sticky_binding(
        &self,
        resolved: &ResolvedRoute,
        session_key: Option<&str>,
        target: &RouteTarget,
    ) -> Option<String> {
        let rc = resolved
            .route_config
            .as_ref()
            .filter(|r| r.sticky_session)?;
        let sid = session_key.map(str::trim).filter(|s| !s.is_empty())?;
        let now = Instant::now();
        let ttl = Duration::from_secs(
            rc.sticky_ttl_secs
                .clamp(MIN_STICKY_TTL_SECS, MAX_STICKY_TTL_SECS),
        );
        let expires = now.checked_add(ttl)?;
        let key = format!("{}:{sid}", resolved.route_name);
        let mut map = self.sticky_sessions.write();
        map.insert(key, target.clone(), expires, now);
        Some(format!("{}/{}", target.provider_id, target.model))
    }
}
