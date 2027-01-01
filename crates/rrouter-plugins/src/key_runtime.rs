use parking_lot::Mutex;
use rrouter_core::{
    keypool::{KeyPool, SlotLimits, SlotSnapshot},
    ApiFormat, ChatRequest, ConfigSnapshot, GenerationOptions, Message, ProviderConfig,
    ProviderKeyRecord, ProviderKeyStatus, Role, Rotation,
};
use rrouter_store::GatewayStore;
use rrouter_upstream::UpstreamClient;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::budget::BudgetTracker;

#[derive(Clone)]
pub struct PickedProviderKey {
    pub key_id: String,
    pub label: String,
    pub secret_ref: String,
}

impl fmt::Debug for PickedProviderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PickedProviderKey")
            .field("key_id", &self.key_id)
            .field("label", &self.label)
            .field("secret_ref", &"<redacted>")
            .finish()
    }
}

#[derive(Debug, Clone)]
pub enum PickOutcome {
    Keyless,

    Picked(PickedProviderKey),

    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailureClass {
    InvalidKey,
    ModelAccessDenied,
    RegionRestricted,
    TemporaryForbidden,
}

pub fn classify_auth_failure(status_code: u16, message: &str) -> AuthFailureClass {
    let msg = message.to_ascii_lowercase();

    const REGION_SIGNALS: &[&str] = &[
        "unsupported_country_region_territory",
        "country, region, or territory",
        "region not supported",
        "country not supported",
        "location is not supported",
        "not available in your country",
        "not available in your region",
        "geo-restricted",
        "geo restricted",
        "geoblocked",
        "blocked in your region",
    ];
    if REGION_SIGNALS.iter().any(|s| msg.contains(s)) {
        return AuthFailureClass::RegionRestricted;
    }

    const MODEL_SIGNALS: &[&str] = &[
        "model_not_found",
        "does not have access to model",
        "do not have access to model",
        "access to model",
        "not allowed to use model",
        "not authorized for model",
        "model is not available",
        "model permission",
        "unsupported model",
        "not enabled for your",
        "on your tier",
        "requires tier",
    ];
    if MODEL_SIGNALS.iter().any(|s| msg.contains(s)) {
        return AuthFailureClass::ModelAccessDenied;
    }

    const INVALID_KEY_SIGNALS: &[&str] = &[
        "invalid_api_key",
        "invalid api key",
        "incorrect api key",
        "api_key_invalid",
        "api key not valid",
        "api key expired",
        "expired api key",
        "key expired",
        "revoked",
        "authentication_error",
        "invalid x-api-key",
        "invalid token",
        "invalid_key",
        "invalid credentials",
        "bad credentials",
        "bad_api_key",
        "account_deactivated",
        "account deactivated",
        "account suspended",
        "key suspended",
        "unauthorized_client",
    ];
    if INVALID_KEY_SIGNALS.iter().any(|s| msg.contains(s)) {
        return AuthFailureClass::InvalidKey;
    }

    if status_code == 401 && (msg.contains("authentication failed") || msg.contains("invalid auth"))
    {
        return AuthFailureClass::InvalidKey;
    }

    AuthFailureClass::TemporaryForbidden
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyRuntimeStatus {
    pub in_cooldown: bool,
    pub cooldown_remaining_secs: u64,
    pub total_picks: u64,
}

struct ManagedProviderPool {
    snapshot_version: u64,
    rotation: Rotation,
    records: Vec<ProviderKeyRecord>,
    index_by_id: HashMap<String, usize>,
    pool: KeyPool,
}

impl ManagedProviderPool {
    fn sync(&mut self, snap_version: u64, rotation: Rotation, records: &[ProviderKeyRecord]) {
        if self.snapshot_version == snap_version
            && self.rotation == rotation
            && self.records.len() == records.len()
        {
            return;
        }
        let mut prev_states: HashMap<String, SlotSnapshot> = HashMap::new();
        for (old_id, &old_idx) in &self.index_by_id {
            if let Some(st) = self.pool.export_slot(old_idx) {
                prev_states.insert(old_id.clone(), st);
            }
        }

        let limits: Vec<SlotLimits> = records
            .iter()
            .map(|r| SlotLimits {
                weight: r.weight.max(1),
                rpm_limit: r.rpm_limit,
                tpm_limit: r.tpm_limit,
            })
            .collect();

        let mut next_pool = KeyPool::with_limits(&limits, rotation);
        let mut next_index = HashMap::with_capacity(records.len());
        for (idx, rec) in records.iter().enumerate() {
            next_index.insert(rec.id.clone(), idx);
            if let Some(prev) = prev_states.remove(&rec.id) {
                next_pool.restore_slot(idx, prev);
            }
            if rec.status == ProviderKeyStatus::Disabled {
                next_pool.disable(idx);
            } else if rec.status == ProviderKeyStatus::Cooldown
                && next_pool.cooldown_remaining(idx, Instant::now()).is_none()
            {
                next_pool.cooldown(idx, Instant::now(), Duration::from_secs(60));
            }
        }

        self.snapshot_version = snap_version;
        self.rotation = rotation;
        self.records = records.to_vec();
        self.index_by_id = next_index;
        self.pool = next_pool;
    }
}

pub type KeyDisabledHook = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

pub struct ProviderKeyPoolManager {
    pools: Mutex<HashMap<String, ManagedProviderPool>>,
    budget: Option<Arc<BudgetTracker>>,
    on_key_disabled: Mutex<Option<KeyDisabledHook>>,
}

impl fmt::Debug for ProviderKeyPoolManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderKeyPoolManager")
            .field("provider_count", &self.pools.lock().len())
            .finish()
    }
}

impl Default for ProviderKeyPoolManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderKeyPoolManager {
    pub fn new() -> Self {
        Self {
            pools: Mutex::new(HashMap::new()),
            budget: None,
            on_key_disabled: Mutex::new(None),
        }
    }

    pub fn with_budget(budget: Arc<BudgetTracker>) -> Self {
        Self {
            pools: Mutex::new(HashMap::new()),
            budget: Some(budget),
            on_key_disabled: Mutex::new(None),
        }
    }

    pub fn reset(&self) {
        self.pools.lock().clear();
    }

    pub fn set_key_disabled_hook(&self, hook: KeyDisabledHook) {
        *self.on_key_disabled.lock() = Some(hook);
    }

    pub fn pick_key(
        &self,
        snap: &ConfigSnapshot,
        provider: &ProviderConfig,
        excluded: &HashSet<String>,
    ) -> PickOutcome {
        self.pick_key_for_model(snap, provider, "", excluded)
    }

    pub fn pick_key_for_model(
        &self,
        snap: &ConfigSnapshot,
        provider: &ProviderConfig,
        model: &str,
        excluded: &HashSet<String>,
    ) -> PickOutcome {
        let Some(records) = snap.provider_keys.get(&provider.id) else {
            return PickOutcome::Keyless;
        };
        if records.is_empty() {
            return PickOutcome::Keyless;
        }

        let now = Instant::now();
        let mut map = self.pools.lock();
        let entry = map
            .entry(provider.id.clone())
            .or_insert_with(|| ManagedProviderPool {
                snapshot_version: 0,
                rotation: provider.rotation,
                records: Vec::new(),
                index_by_id: HashMap::new(),
                pool: KeyPool::new(0, provider.rotation),
            });
        entry.sync(snap.version, provider.rotation, records);

        let mut priorities: Vec<i32> = entry.records.iter().map(|r| r.priority).collect();
        priorities.dedup();

        for prio in priorities {
            let records_ref = &entry.records;
            let budget_ref = self.budget.as_ref();
            if let Some(chosen_idx) = entry.pool.pick_for_model(model, now, |idx| {
                records_ref.get(idx).is_some_and(|r| {
                    r.priority == prio
                        && !excluded.contains(&r.id)
                        && !budget_ref.is_some_and(|b| b.is_provider_key_over_quota(r))
                })
            }) {
                let rec = &entry.records[chosen_idx];
                return PickOutcome::Picked(PickedProviderKey {
                    key_id: rec.id.clone(),
                    label: rec.label.clone(),
                    secret_ref: rec.secret_ref.clone(),
                });
            }
        }

        PickOutcome::Exhausted
    }

    pub fn record_tokens(&self, provider_id: &str, key_id: &str, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let now = Instant::now();
        let mut map = self.pools.lock();
        if let Some(pool_entry) = map.get_mut(provider_id) {
            if let Some(&idx) = pool_entry.index_by_id.get(key_id) {
                pool_entry.pool.record_tokens(idx, now, tokens);
            }
        }
    }

    pub fn record_rate_limit(
        &self,
        provider_id: &str,
        key_id: &str,
        retry_after: Option<Duration>,
    ) {
        self.record_rate_limit_for_model(provider_id, key_id, "", retry_after);
    }

    pub fn record_rate_limit_for_model(
        &self,
        provider_id: &str,
        key_id: &str,
        model: &str,
        retry_after: Option<Duration>,
    ) {
        let wait = retry_after
            .unwrap_or(Duration::from_secs(30))
            .clamp(Duration::from_secs(1), Duration::from_secs(3600));
        let now = Instant::now();
        let mut map = self.pools.lock();
        if let Some(pool_entry) = map.get_mut(provider_id) {
            if let Some(&idx) = pool_entry.index_by_id.get(key_id) {
                pool_entry.pool.cooldown_model(idx, model, now, wait);
            }
        }
    }

    pub fn record_auth_failure(
        &self,
        store: &GatewayStore,
        provider_id: &str,
        key_id: &str,
        status_code: u16,
        message: &str,
    ) -> AuthFailureClass {
        self.record_auth_failure_for_model(store, provider_id, key_id, "", status_code, message)
    }

    pub fn record_auth_failure_for_model(
        &self,
        store: &GatewayStore,
        provider_id: &str,
        key_id: &str,
        model: &str,
        status_code: u16,
        message: &str,
    ) -> AuthFailureClass {
        let (class, disable_reason) =
            self.apply_auth_failure_in_memory(provider_id, key_id, model, status_code, message);
        if let Some(reason) = disable_reason {
            let _ =
                store.set_provider_key_status(key_id, ProviderKeyStatus::Disabled, Some(&reason));
            store.record_audit(
                "system",
                "provider_key.auto_disabled",
                &format!("{provider_id}/{key_id}"),
                Some(&reason),
                None,
            );
            let hook = self.on_key_disabled.lock().clone();
            if let Some(cb) = hook {
                cb(provider_id, key_id, &reason);
            }
        }
        class
    }

    pub async fn record_auth_failure_for_model_async(
        &self,
        store: &GatewayStore,
        provider_id: &str,
        key_id: &str,
        model: &str,
        status_code: u16,
        message: &str,
    ) -> AuthFailureClass {
        let (class, disable_reason) =
            self.apply_auth_failure_in_memory(provider_id, key_id, model, status_code, message);
        if let Some(reason) = disable_reason {
            let _ = store
                .set_provider_key_status_async(key_id, ProviderKeyStatus::Disabled, Some(&reason))
                .await;
            store.record_audit(
                "system",
                "provider_key.auto_disabled",
                &format!("{provider_id}/{key_id}"),
                Some(&reason),
                None,
            );
            let hook = self.on_key_disabled.lock().clone();
            if let Some(cb) = hook {
                cb(provider_id, key_id, &reason);
            }
        }
        class
    }

    fn apply_auth_failure_in_memory(
        &self,
        provider_id: &str,
        key_id: &str,
        model: &str,
        status_code: u16,
        message: &str,
    ) -> (AuthFailureClass, Option<String>) {
        let class = classify_auth_failure(status_code, message);
        match class {
            AuthFailureClass::InvalidKey => {
                {
                    let mut map = self.pools.lock();
                    if let Some(pool_entry) = map.get_mut(provider_id) {
                        if let Some(&idx) = pool_entry.index_by_id.get(key_id) {
                            pool_entry.pool.disable(idx);
                        }
                    }
                }
                let clean_msg: String = message.chars().take(160).collect();
                let reason = format!("HTTP {status_code}: {clean_msg}");
                (class, Some(reason))
            }
            AuthFailureClass::ModelAccessDenied => {
                let now = Instant::now();
                let mut map = self.pools.lock();
                if let Some(pool_entry) = map.get_mut(provider_id) {
                    if let Some(&idx) = pool_entry.index_by_id.get(key_id) {
                        pool_entry
                            .pool
                            .cooldown_model(idx, model, now, Duration::from_secs(300));
                    }
                }
                (class, None)
            }
            AuthFailureClass::RegionRestricted => {
                let now = Instant::now();
                let mut map = self.pools.lock();
                if let Some(pool_entry) = map.get_mut(provider_id) {
                    if let Some(&idx) = pool_entry.index_by_id.get(key_id) {
                        pool_entry
                            .pool
                            .cooldown_model(idx, "", now, Duration::from_secs(300));
                    }
                }
                (class, None)
            }
            AuthFailureClass::TemporaryForbidden => {
                let now = Instant::now();
                let mut map = self.pools.lock();
                if let Some(pool_entry) = map.get_mut(provider_id) {
                    if let Some(&idx) = pool_entry.index_by_id.get(key_id) {
                        pool_entry
                            .pool
                            .cooldown_model(idx, "", now, Duration::from_secs(60));
                    }
                }
                (class, None)
            }
        }
    }

    pub fn clear_cooldowns(&self, provider_id: &str, key_ids: &[String]) {
        let mut map = self.pools.lock();
        if let Some(pool_entry) = map.get_mut(provider_id) {
            if key_ids.is_empty() {
                for &idx in pool_entry.index_by_id.values() {
                    pool_entry.pool.clear_cooldown(idx);
                }
            } else {
                for kid in key_ids {
                    if let Some(&idx) = pool_entry.index_by_id.get(kid) {
                        pool_entry.pool.clear_cooldown(idx);
                    }
                }
            }
        }
    }

    pub fn runtime_statuses(
        &self,
        snap: &ConfigSnapshot,
        provider_id: &str,
    ) -> HashMap<String, KeyRuntimeStatus> {
        let mut out = HashMap::new();
        let Some(provider) = snap.providers.get(provider_id) else {
            return out;
        };
        let Some(records) = snap.provider_keys.get(provider_id) else {
            return out;
        };
        let now = Instant::now();
        let mut map = self.pools.lock();
        if let Some(entry) = map.get_mut(provider_id) {
            entry.sync(snap.version, provider.rotation, records);
            for (kid, &idx) in &entry.index_by_id {
                let rem = entry
                    .pool
                    .cooldown_remaining(idx, now)
                    .map(|d| d.as_secs().max(1))
                    .unwrap_or(0);
                let picks = entry.pool.slot_uses(idx);
                out.insert(
                    kid.clone(),
                    KeyRuntimeStatus {
                        in_cooldown: rem > 0,
                        cooldown_remaining_secs: rem,
                        total_picks: picks,
                    },
                );
            }
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderKeyTestResult {
    pub key_id: String,
    pub label: String,
    pub last4: String,
    pub ok: bool,
    pub status_code: u16,
    pub latency_ms: u64,
    pub error: Option<String>,
}

pub async fn test_provider_key_connection(
    store: &GatewayStore,
    upstream: &UpstreamClient,
    provider: &ProviderConfig,
    key: &ProviderKeyRecord,
    model_override: Option<&str>,
) -> ProviderKeyTestResult {
    let start = Instant::now();
    let secret = match store.cipher().resolve(&key.secret_ref) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return ProviderKeyTestResult {
                key_id: key.id.clone(),
                label: key.label.clone(),
                last4: key.last4.clone(),
                ok: false,
                status_code: 400,
                latency_ms: start.elapsed().as_millis() as u64,
                error: Some("empty secret reference".into()),
            };
        }
        Err(e) => {
            return ProviderKeyTestResult {
                key_id: key.id.clone(),
                label: key.label.clone(),
                last4: key.last4.clone(),
                ok: false,
                status_code: e.status.as_u16(),
                latency_ms: start.elapsed().as_millis() as u64,
                error: Some(e.message),
            };
        }
    };

    let header_name = provider
        .auth_header
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| provider.preset.default_auth_header());
    let prefix = provider
        .auth_prefix
        .as_deref()
        .unwrap_or_else(|| provider.preset.default_auth_prefix());
    let mut auth_headers = HashMap::new();
    auth_headers.insert(header_name.to_string(), format!("{prefix}{secret}"));

    if model_override.is_none() && provider.format != ApiFormat::Anthropic {
        let probe_path = if provider.format == ApiFormat::Gemini {
            "/v1beta/models"
        } else {
            "/v1/models"
        };
        match upstream
            .send_json(provider, http::Method::GET, probe_path, None, &auth_headers)
            .await
        {
            Ok(up) => {
                return ProviderKeyTestResult {
                    key_id: key.id.clone(),
                    label: key.label.clone(),
                    last4: key.last4.clone(),
                    ok: true,
                    status_code: up.status.as_u16(),
                    latency_ms: up.latency_ms,
                    error: None,
                };
            }
            Err(fault) if fault.status.as_u16() != 404 && fault.status.as_u16() != 405 => {
                return ProviderKeyTestResult {
                    key_id: key.id.clone(),
                    label: key.label.clone(),
                    last4: key.last4.clone(),
                    ok: false,
                    status_code: fault.status.as_u16(),
                    latency_ms: start.elapsed().as_millis() as u64,
                    error: Some(fault.message),
                };
            }
            Err(_) => {}
        }
    }

    let probe_model = model_override
        .map(str::to_string)
        .or_else(|| provider.models.first().cloned())
        .unwrap_or_else(|| match provider.format {
            ApiFormat::Anthropic => "claude-3-5-haiku-latest".into(),
            ApiFormat::Gemini => "gemini-2.5-flash".into(),
            _ => "gpt-4o-mini".into(),
        });

    let ping_req = ChatRequest {
        model: probe_model,
        messages: vec![Message::text(Role::User, "ping")],
        options: GenerationOptions {
            max_output_tokens: Some(1),
            ..GenerationOptions::default()
        },
        store: Some(false),
        ..ChatRequest::default()
    };

    match upstream.send_chat(provider, &ping_req, &auth_headers).await {
        Ok((_, ttfb)) => ProviderKeyTestResult {
            key_id: key.id.clone(),
            label: key.label.clone(),
            last4: key.last4.clone(),
            ok: true,
            status_code: 200,
            latency_ms: ttfb,
            error: None,
        },
        Err(fault) => ProviderKeyTestResult {
            key_id: key.id.clone(),
            label: key.label.clone(),
            last4: key.last4.clone(),
            ok: false,
            status_code: fault.status.as_u16(),
            latency_ms: start.elapsed().as_millis() as u64,
            error: Some(fault.message),
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rrouter_core::{BootConfig, VendorPreset};
    use rrouter_store::{BulkKeyImportOptions, SecretCipher};

    #[test]
    fn f18_403_model_or_region_error_cools_down_instead_of_disabling_key() {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f18-master")).unwrap();
        let prov = store
            .upsert_provider(
                ProviderConfig {
                    id: "p1".into(),
                    name: "p1".into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: "https://api.openai.com".into(),
                    models: vec!["gpt-4o".into(), "gpt-4o-mini".into()],
                    ..ProviderConfig::default()
                },
                None,
            )
            .unwrap();
        store
            .import_bulk_provider_keys(
                "p1",
                "k1, sk-test-key-1111\nk2, sk-test-key-2222\n",
                BulkKeyImportOptions::default(),
            )
            .unwrap();

        let keys = store.list_provider_keys("p1");
        let k1 = &keys[0];
        let k2 = &keys[1];
        let manager = ProviderKeyPoolManager::new();
        let snap = store.snapshot();

        // Prime pool
        assert!(matches!(
            manager.pick_key_for_model(&snap, &prov, "gpt-4o", &HashSet::new()),
            PickOutcome::Picked(_)
        ));

        // 403 model access denied on k1 must NOT permanently disable k1 in DB
        let cls = manager.record_auth_failure_for_model(
            &store,
            "p1",
            &k1.id,
            "gpt-4o",
            403,
            "You do not have access to model gpt-4o on your tier",
        );
        assert_eq!(cls, AuthFailureClass::ModelAccessDenied);
        let after_model_403 = store.list_provider_keys("p1");
        let k1_after = after_model_403.iter().find(|k| k.id == k1.id).unwrap();
        assert_eq!(
            k1_after.status,
            ProviderKeyStatus::Active,
            "403 model access error must not permanently disable key"
        );
        // k1 is cooled down for gpt-4o (so gpt-4o picks k2), but still available for gpt-4o-mini
        match manager.pick_key_for_model(&snap, &prov, "gpt-4o", &HashSet::new()) {
            PickOutcome::Picked(p) => assert_eq!(p.key_id, k2.id),
            other => panic!("expected k2 for gpt-4o, got {other:?}"),
        }
        let mut excl_k2 = HashSet::new();
        excl_k2.insert(k2.id.clone());
        match manager.pick_key_for_model(&snap, &prov, "gpt-4o-mini", &excl_k2) {
            PickOutcome::Picked(p) => assert_eq!(p.key_id, k1.id),
            other => panic!("expected k1 still usable for gpt-4o-mini, got {other:?}"),
        }

        // 403 region blocked on k2 must NOT permanently disable k2 in DB, puts k2 in cooldown
        let cls = manager.record_auth_failure_for_model(
            &store,
            "p1",
            &k2.id,
            "gpt-4o",
            403,
            "Country, region, or territory not supported",
        );
        assert_eq!(cls, AuthFailureClass::RegionRestricted);
        let after_region_403 = store.list_provider_keys("p1");
        let k2_after = after_region_403.iter().find(|k| k.id == k2.id).unwrap();
        assert_eq!(
            k2_after.status,
            ProviderKeyStatus::Active,
            "403 region error must not permanently disable key"
        );
        assert!(
            manager.runtime_statuses(&snap, "p1")[&k2.id].in_cooldown,
            "region-restricted key must enter cooldown"
        );

        // Generic ambiguous 403 must also cooldown, not disable
        let cls = manager.record_auth_failure_for_model(
            &store,
            "p1",
            &k1.id,
            "gpt-4o",
            403,
            "Cloudflare WAF challenge blocked request",
        );
        assert_eq!(cls, AuthFailureClass::TemporaryForbidden);
        assert_eq!(
            store
                .list_provider_keys("p1")
                .iter()
                .find(|k| k.id == k1.id)
                .unwrap()
                .status,
            ProviderKeyStatus::Active
        );

        // 401 clear invalid api key MUST permanently disable k1
        let cls = manager.record_auth_failure_for_model(
            &store,
            "p1",
            &k1.id,
            "gpt-4o",
            401,
            "Incorrect API key provided: invalid_api_key",
        );
        assert_eq!(cls, AuthFailureClass::InvalidKey);
        let after_401 = store.list_provider_keys("p1");
        let k1_final = after_401.iter().find(|k| k.id == k1.id).unwrap();
        assert_eq!(
            k1_final.status,
            ProviderKeyStatus::Disabled,
            "clear 401 invalid API key must disable key"
        );
    }
}
