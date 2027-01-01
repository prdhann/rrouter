use async_trait::async_trait;
use chrono::Utc;
use parking_lot::{Mutex, RwLock};
use rrouter_core::{
    ClientContext, ConfigSnapshot, Fault, GatewayResult, KeyProfile, Plugin, PluginAction,
    ProviderKeyRecord, Usage,
};
use rrouter_store::GatewayStore;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::warn;

use crate::pricing::{estimate_cost_usd, estimate_request_input_tokens};

/// Conservative default output token estimate reserved when a client omits `max_tokens`.
pub const DEFAULT_ESTIMATED_OUTPUT_TOKENS: u64 = 32;
const STALE_RESERVATION_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone)]
struct InFlightReservation {
    key_id: String,
    tokens: u64,
    usd: f64,
    created_at: Instant,
}

#[derive(Debug, Default)]
struct SpendLedger {
    day_key: String,
    month_key: String,
    client_daily_usd: HashMap<String, f64>,
    client_monthly_usd: HashMap<String, f64>,
    client_daily_tokens: HashMap<String, u64>,
    client_monthly_tokens: HashMap<String, u64>,
    provider_key_usd: HashMap<String, f64>,
    inflight: HashMap<String, InFlightReservation>,
    client_reserved_tokens: HashMap<String, u64>,
    client_reserved_usd: HashMap<String, f64>,
}

impl SpendLedger {
    fn ensure_current_period(&mut self, today: &str, month: &str) {
        if self.day_key != today {
            self.day_key = today.to_string();
            self.client_daily_usd.clear();
            self.client_daily_tokens.clear();
        }
        if self.month_key != month {
            self.month_key = month.to_string();
            self.client_monthly_usd.clear();
            self.client_monthly_tokens.clear();
        }
    }

    fn prune_stale_reservations(&mut self, now: Instant) {
        let stale_ids: Vec<String> = self
            .inflight
            .iter()
            .filter(|(_, r)| now.saturating_duration_since(r.created_at) >= STALE_RESERVATION_TTL)
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale_ids {
            self.release_reservation(&id);
        }
    }

    fn release_reservation(&mut self, request_id: &str) {
        if let Some(res) = self.inflight.remove(request_id) {
            if let Some(toks) = self.client_reserved_tokens.get_mut(&res.key_id) {
                *toks = toks.saturating_sub(res.tokens);
                if *toks == 0 {
                    self.client_reserved_tokens.remove(&res.key_id);
                }
            }
            if let Some(usd) = self.client_reserved_usd.get_mut(&res.key_id) {
                *usd = (*usd - res.usd).max(0.0);
                if *usd <= 1e-12 {
                    self.client_reserved_usd.remove(&res.key_id);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ClientBudgetStatus {
    pub key_id: String,
    pub key_name: String,
    pub active: bool,
    pub expired: bool,
    pub daily_spent_usd: f64,
    pub daily_budget_usd: Option<f64>,
    pub monthly_spent_usd: f64,
    pub monthly_budget_usd: Option<f64>,
    pub daily_tokens_used: u64,
    pub daily_token_limit: Option<u64>,
    pub monthly_tokens_used: u64,
    pub monthly_token_limit: Option<u64>,
    pub tpm_limit: u64,
}

#[derive(Debug, Default)]
struct TpmWindow {
    entries: VecDeque<(Instant, u64)>,
    sum: u64,
}

#[derive(Debug)]
pub struct BudgetReservationGuard {
    tracker: Arc<BudgetTracker>,
    request_id: String,
    active: bool,
}

impl BudgetReservationGuard {
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn disarm(&mut self) {
        self.active = false;
    }

    pub fn release(mut self) {
        if self.active {
            self.active = false;
            self.tracker.release_reservation(&self.request_id);
        }
    }
}

impl Drop for BudgetReservationGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.tracker.release_reservation(&self.request_id);
        }
    }
}

#[derive(Debug)]
pub struct BudgetTracker {
    ledger: RwLock<SpendLedger>,
    client_tpm: Mutex<HashMap<String, TpmWindow>>,
    store: Option<Arc<GatewayStore>>,
}

impl BudgetTracker {
    pub fn new(store: &Arc<GatewayStore>) -> Arc<Self> {
        let now = Utc::now().format("%Y-%m-%d").to_string();
        let month = now[..7].to_string();
        let seeded = store.query_initial_spend(&now, &month).unwrap_or_default();

        Arc::new(Self {
            ledger: RwLock::new(SpendLedger {
                day_key: now,
                month_key: month,
                client_daily_usd: seeded.client_daily_usd,
                client_monthly_usd: seeded.client_monthly_usd,
                client_daily_tokens: seeded.client_daily_tokens,
                client_monthly_tokens: seeded.client_monthly_tokens,
                provider_key_usd: seeded.provider_key_usd,
                inflight: HashMap::new(),
                client_reserved_tokens: HashMap::new(),
                client_reserved_usd: HashMap::new(),
            }),
            client_tpm: Mutex::new(HashMap::new()),
            store: Some(Arc::clone(store)),
        })
    }

    pub fn reload_from_store(&self, store: &GatewayStore) {
        let (today, month) = Self::current_period_keys();
        let seeded = store
            .query_initial_spend(&today, &month)
            .unwrap_or_default();
        let mut ledger = self.ledger.write();
        *ledger = SpendLedger {
            day_key: today,
            month_key: month,
            client_daily_usd: seeded.client_daily_usd,
            client_monthly_usd: seeded.client_monthly_usd,
            client_daily_tokens: seeded.client_daily_tokens,
            client_monthly_tokens: seeded.client_monthly_tokens,
            provider_key_usd: seeded.provider_key_usd,
            inflight: HashMap::new(),
            client_reserved_tokens: HashMap::new(),
            client_reserved_usd: HashMap::new(),
        };
        self.client_tpm.lock().clear();
    }

    fn current_period_keys() -> (String, String) {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let month = today[..7].to_string();
        (today, month)
    }

    pub fn check_client_limits(&self, profile: &KeyProfile) -> GatewayResult<Option<String>> {
        self.check_or_reserve_limits(None, profile, 0, 0.0)
    }

    pub fn reserve_client_limits(
        &self,
        request_id: &str,
        profile: &KeyProfile,
        est_tokens: u64,
        est_usd: f64,
    ) -> GatewayResult<Option<String>> {
        self.check_or_reserve_limits(Some(request_id), profile, est_tokens, est_usd)
    }

    pub fn reserve_client_limits_guard(
        self: &Arc<Self>,
        request_id: &str,
        profile: &KeyProfile,
        est_tokens: u64,
        est_usd: f64,
    ) -> GatewayResult<(Option<String>, BudgetReservationGuard)> {
        let warning =
            self.check_or_reserve_limits(Some(request_id), profile, est_tokens, est_usd)?;
        let guard = BudgetReservationGuard {
            tracker: Arc::clone(self),
            request_id: request_id.to_string(),
            active: true,
        };
        Ok((warning, guard))
    }

    pub fn release_reservation(&self, request_id: &str) {
        let mut guard = self.ledger.write();
        guard.release_reservation(request_id);
    }

    fn check_or_reserve_limits(
        &self,
        reserve_request_id: Option<&str>,
        profile: &KeyProfile,
        est_tokens: u64,
        est_usd: f64,
    ) -> GatewayResult<Option<String>> {
        let now_inst = Instant::now();
        let has_daily = profile.daily_budget_usd.is_some_and(|b| b > 0.0);
        let has_monthly = profile.monthly_budget_usd.is_some_and(|b| b > 0.0);
        let has_daily_tok = profile.daily_token_limit.is_some_and(|t| t > 0);
        let has_monthly_tok = profile.monthly_token_limit.is_some_and(|t| t > 0);
        let has_tpm = profile.tpm_limit > 0;

        if !has_tpm && !has_daily && !has_monthly && !has_daily_tok && !has_monthly_tok {
            return Ok(None);
        }

        let (today, month) = Self::current_period_keys();
        let mut guard = self.ledger.write();
        guard.ensure_current_period(&today, &month);
        guard.prune_stale_reservations(now_inst);

        let reserved_tokens = guard
            .client_reserved_tokens
            .get(&profile.key_id)
            .copied()
            .unwrap_or(0);
        let reserved_usd = guard
            .client_reserved_usd
            .get(&profile.key_id)
            .copied()
            .unwrap_or(0.0);

        if has_tpm {
            let cutoff = now_inst.checked_sub(Duration::from_secs(60));
            let mut map = self.client_tpm.lock();
            let win_sum = if let Some(win) = map.get_mut(&profile.key_id) {
                if let Some(cut) = cutoff {
                    while win.entries.front().is_some_and(|&(t, _)| t <= cut) {
                        if let Some((_, toks)) = win.entries.pop_front() {
                            win.sum = win.sum.saturating_sub(toks);
                        }
                    }
                }
                win.sum
            } else {
                0
            };
            let effective_tpm = win_sum.saturating_add(reserved_tokens);
            if effective_tpm >= profile.tpm_limit
                || effective_tpm.saturating_add(est_tokens) > profile.tpm_limit
            {
                let retry_after = map
                    .get(&profile.key_id)
                    .and_then(|win| win.entries.front())
                    .map(|&(oldest, _)| {
                        Duration::from_secs(60).saturating_sub(now_inst.duration_since(oldest))
                    })
                    .unwrap_or(Duration::from_secs(1));
                return Err(Fault::rate_limited(
                    format!(
                        "key `{}` exceeded token rate limit ({} tokens/min)",
                        profile.name, profile.tpm_limit
                    ),
                    Some(retry_after),
                ));
            }
        }

        let daily_spent = guard
            .client_daily_usd
            .get(&profile.key_id)
            .copied()
            .unwrap_or(0.0);
        let monthly_spent = guard
            .client_monthly_usd
            .get(&profile.key_id)
            .copied()
            .unwrap_or(0.0);
        let daily_tokens = guard
            .client_daily_tokens
            .get(&profile.key_id)
            .copied()
            .unwrap_or(0);
        let monthly_tokens = guard
            .client_monthly_tokens
            .get(&profile.key_id)
            .copied()
            .unwrap_or(0);

        let eff_daily_usd = daily_spent + reserved_usd;
        let eff_monthly_usd = monthly_spent + reserved_usd;
        let eff_daily_tokens = daily_tokens.saturating_add(reserved_tokens);
        let eff_monthly_tokens = monthly_tokens.saturating_add(reserved_tokens);

        let mut warnings = Vec::new();
        let max_res_usd = est_usd.max(0.0);
        let max_res_tokens = est_tokens;

        if let Some(limit) = profile.daily_budget_usd.filter(|&b| b > 0.0) {
            if eff_daily_usd >= limit || eff_daily_usd + est_usd > limit {
                return Err(Fault::budget_exceeded(format!(
                    "key `{}` reached daily budget limit (${eff_daily_usd:.4} / ${limit:.4})",
                    profile.name
                )));
            }
            if daily_spent >= 0.8 * limit {
                let pct = (daily_spent / limit) * 100.0;
                warnings.push(format!(
                    "daily budget at {pct:.1}% (${daily_spent:.4}/${limit:.4})"
                ));
            }
        }

        if let Some(limit) = profile.monthly_budget_usd.filter(|&b| b > 0.0) {
            if eff_monthly_usd >= limit || eff_monthly_usd + est_usd > limit {
                return Err(Fault::budget_exceeded(format!(
                    "key `{}` reached monthly budget limit (${eff_monthly_usd:.4} / ${limit:.4})",
                    profile.name
                )));
            }
            if monthly_spent >= 0.8 * limit {
                let pct = (monthly_spent / limit) * 100.0;
                warnings.push(format!(
                    "monthly budget at {pct:.1}% (${monthly_spent:.4}/${limit:.4})"
                ));
            }
        }

        if let Some(limit) = profile.daily_token_limit.filter(|&t| t > 0) {
            if eff_daily_tokens >= limit || eff_daily_tokens.saturating_add(est_tokens) > limit {
                return Err(Fault::budget_exceeded(format!(
                    "key `{}` reached daily token limit ({eff_daily_tokens} / {limit} tokens)",
                    profile.name
                )));
            }
            if (daily_tokens as f64) >= 0.8 * (limit as f64) {
                let pct = (daily_tokens as f64 / limit as f64) * 100.0;
                warnings.push(format!(
                    "daily tokens at {pct:.1}% ({daily_tokens}/{limit})"
                ));
            }
        }

        if let Some(limit) = profile.monthly_token_limit.filter(|&t| t > 0) {
            if eff_monthly_tokens >= limit || eff_monthly_tokens.saturating_add(est_tokens) > limit
            {
                return Err(Fault::budget_exceeded(format!(
                    "key `{}` reached monthly token limit ({eff_monthly_tokens} / {limit} tokens)",
                    profile.name
                )));
            }
            if (monthly_tokens as f64) >= 0.8 * (limit as f64) {
                let pct = (monthly_tokens as f64 / limit as f64) * 100.0;
                warnings.push(format!(
                    "monthly tokens at {pct:.1}% ({monthly_tokens}/{limit})"
                ));
            }
        }

        if let Some(req_id) = reserve_request_id {
            if max_res_tokens > 0 || max_res_usd > 0.0 {
                guard.release_reservation(req_id);
                guard.inflight.insert(
                    req_id.to_string(),
                    InFlightReservation {
                        key_id: profile.key_id.clone(),
                        tokens: max_res_tokens,
                        usd: max_res_usd,
                        created_at: now_inst,
                    },
                );
                if max_res_tokens > 0 {
                    let rt = guard
                        .client_reserved_tokens
                        .entry(profile.key_id.clone())
                        .or_insert(0);
                    *rt = rt.saturating_add(max_res_tokens);
                }
                if max_res_usd > 0.0 {
                    *guard
                        .client_reserved_usd
                        .entry(profile.key_id.clone())
                        .or_insert(0.0) += max_res_usd;
                }
            }
        }

        if warnings.is_empty() {
            Ok(None)
        } else {
            Ok(Some(warnings.join("; ")))
        }
    }

    pub fn reconcile_usage(
        &self,
        request_id: &str,
        client_key_id: Option<&str>,
        provider_key_id: Option<&str>,
        tokens: u64,
        cost_usd: Option<f64>,
    ) {
        if tokens > 0 {
            if let Some(ck) = client_key_id {
                let now = Instant::now();
                let cutoff = now.checked_sub(Duration::from_secs(60));
                let mut map = self.client_tpm.lock();
                if map.len() > 2048 && !map.contains_key(ck) {
                    if let Some(cut) = cutoff {
                        map.retain(|_, w| w.entries.back().is_some_and(|&(t, _)| t > cut));
                    }
                }
                let win = map.entry(ck.to_string()).or_default();
                if let Some(cut) = cutoff {
                    while win.entries.front().is_some_and(|&(t, _)| t <= cut) {
                        if let Some((_, tks)) = win.entries.pop_front() {
                            win.sum = win.sum.saturating_sub(tks);
                        }
                    }
                }
                win.entries.push_back((now, tokens));
                win.sum = win.sum.saturating_add(tokens);
            }
        }

        let (today, month) = Self::current_period_keys();
        let mut guard = self.ledger.write();
        guard.ensure_current_period(&today, &month);
        guard.release_reservation(request_id);

        let has_cost = cost_usd.is_some_and(|c| c > 0.0);
        if tokens > 0 || has_cost {
            if let Some(ck) = client_key_id {
                if tokens > 0 {
                    let dt = guard.client_daily_tokens.entry(ck.to_string()).or_insert(0);
                    *dt = dt.saturating_add(tokens);
                    let mt = guard
                        .client_monthly_tokens
                        .entry(ck.to_string())
                        .or_insert(0);
                    *mt = mt.saturating_add(tokens);
                }
                if let Some(cost) = cost_usd.filter(|&c| c > 0.0) {
                    *guard.client_daily_usd.entry(ck.to_string()).or_insert(0.0) += cost;
                    *guard
                        .client_monthly_usd
                        .entry(ck.to_string())
                        .or_insert(0.0) += cost;
                }
            }
            if let Some(cost) = cost_usd.filter(|&c| c > 0.0) {
                if let Some(pk) = provider_key_id {
                    *guard.provider_key_usd.entry(pk.to_string()).or_insert(0.0) += cost;
                }
            }
            drop(guard);
            if let Some(ref store) = self.store {
                store.record_spend_aggregate(
                    &today,
                    &month,
                    client_key_id,
                    provider_key_id,
                    tokens,
                    cost_usd,
                );
            }
        }
    }

    pub fn record_usage(
        &self,
        client_key_id: Option<&str>,
        provider_key_id: Option<&str>,
        tokens: u64,
        cost_usd: Option<f64>,
    ) {
        if tokens > 0 {
            if let Some(ck) = client_key_id {
                let now = Instant::now();
                let cutoff = now.checked_sub(Duration::from_secs(60));
                let mut map = self.client_tpm.lock();
                if map.len() > 2048 && !map.contains_key(ck) {
                    if let Some(cut) = cutoff {
                        map.retain(|_, w| w.entries.back().is_some_and(|&(t, _)| t > cut));
                    }
                }
                let win = map.entry(ck.to_string()).or_default();
                if let Some(cut) = cutoff {
                    while win.entries.front().is_some_and(|&(t, _)| t <= cut) {
                        if let Some((_, tks)) = win.entries.pop_front() {
                            win.sum = win.sum.saturating_sub(tks);
                        }
                    }
                }
                win.entries.push_back((now, tokens));
                win.sum = win.sum.saturating_add(tokens);
            }
        }

        let has_cost = cost_usd.is_some_and(|c| c > 0.0);
        if tokens > 0 || has_cost {
            let (today, month) = Self::current_period_keys();
            let mut guard = self.ledger.write();
            guard.ensure_current_period(&today, &month);
            if let Some(ck) = client_key_id {
                if tokens > 0 {
                    let dt = guard.client_daily_tokens.entry(ck.to_string()).or_insert(0);
                    *dt = dt.saturating_add(tokens);
                    let mt = guard
                        .client_monthly_tokens
                        .entry(ck.to_string())
                        .or_insert(0);
                    *mt = mt.saturating_add(tokens);
                }
                if let Some(cost) = cost_usd.filter(|&c| c > 0.0) {
                    *guard.client_daily_usd.entry(ck.to_string()).or_insert(0.0) += cost;
                    *guard
                        .client_monthly_usd
                        .entry(ck.to_string())
                        .or_insert(0.0) += cost;
                }
            }
            if let Some(cost) = cost_usd.filter(|&c| c > 0.0) {
                if let Some(pk) = provider_key_id {
                    *guard.provider_key_usd.entry(pk.to_string()).or_insert(0.0) += cost;
                }
            }
            drop(guard);
            if let Some(ref store) = self.store {
                store.record_spend_aggregate(
                    &today,
                    &month,
                    client_key_id,
                    provider_key_id,
                    tokens,
                    cost_usd,
                );
            }
        }
    }

    pub fn provider_key_spend(&self, provider_key_id: &str) -> f64 {
        self.ledger
            .read()
            .provider_key_usd
            .get(provider_key_id)
            .copied()
            .unwrap_or(0.0)
    }

    pub fn is_provider_key_over_quota(&self, key: &ProviderKeyRecord) -> bool {
        let Some(limit) = key.quota_limit_usd.filter(|&q| q > 0.0) else {
            return false;
        };
        self.provider_key_spend(&key.id) >= limit
    }

    pub fn client_budget_statuses(&self, snap: &ConfigSnapshot) -> Vec<ClientBudgetStatus> {
        let (today, month) = Self::current_period_keys();
        let mut guard = self.ledger.write();
        guard.ensure_current_period(&today, &month);

        let now = Utc::now();
        let mut list: Vec<ClientBudgetStatus> = snap
            .keys_by_hash
            .values()
            .map(|rec| {
                let expired = rec.profile.expires_at.is_some_and(|exp| exp <= now);
                ClientBudgetStatus {
                    key_id: rec.id.clone(),
                    key_name: rec.profile.name.clone(),
                    active: rec.active,
                    expired,
                    daily_spent_usd: guard.client_daily_usd.get(&rec.id).copied().unwrap_or(0.0),
                    daily_budget_usd: rec.profile.daily_budget_usd,
                    monthly_spent_usd: guard
                        .client_monthly_usd
                        .get(&rec.id)
                        .copied()
                        .unwrap_or(0.0),
                    monthly_budget_usd: rec.profile.monthly_budget_usd,
                    daily_tokens_used: guard.client_daily_tokens.get(&rec.id).copied().unwrap_or(0),
                    daily_token_limit: rec.profile.daily_token_limit,
                    monthly_tokens_used: guard
                        .client_monthly_tokens
                        .get(&rec.id)
                        .copied()
                        .unwrap_or(0),
                    monthly_token_limit: rec.profile.monthly_token_limit,
                    tpm_limit: rec.profile.tpm_limit,
                }
            })
            .collect();
        list.sort_by(|a, b| a.key_name.cmp(&b.key_name));
        list
    }
}

#[derive(Debug, Clone)]
pub struct BudgetPlugin {
    tracker: Arc<BudgetTracker>,
    store: Option<Arc<GatewayStore>>,
}

impl BudgetPlugin {
    pub fn new(tracker: Arc<BudgetTracker>) -> Self {
        Self {
            tracker,
            store: None,
        }
    }

    pub fn with_store(tracker: Arc<BudgetTracker>, store: Arc<GatewayStore>) -> Self {
        Self {
            tracker,
            store: Some(store),
        }
    }

    fn estimate_reservation(&self, cx: &ClientContext) -> (u64, f64) {
        let est_in = estimate_request_input_tokens(&cx.request).max(1);
        let est_out = cx
            .request
            .options
            .max_output_tokens
            .unwrap_or(DEFAULT_ESTIMATED_OUTPUT_TOKENS);
        let est_tokens = est_in.saturating_add(est_out);

        let est_usd = self
            .store
            .as_ref()
            .map(|store| {
                let snap = store.snapshot();
                let u = Some(Usage::new(est_in, est_out));
                let mut model_ref = cx.request.model.trim().to_string();
                if model_ref.is_empty() {
                    if let Some(def) = cx
                        .key_profile
                        .as_ref()
                        .and_then(|p| p.default_route.as_ref())
                    {
                        model_ref = def.trim().to_string();
                    }
                }
                if model_ref.is_empty() {
                    return 0.0;
                }

                // 1. Exact enabled route or longest-first glob enabled route
                let matched_route =
                    snap.routes
                        .get(&model_ref)
                        .filter(|r| r.enabled)
                        .or_else(|| {
                            let mut globs: Vec<&rrouter_core::RouteConfig> = snap
                                .routes
                                .values()
                                .filter(|r| {
                                    r.enabled && (r.name.contains('*') || r.name.contains('?'))
                                })
                                .collect();
                            globs.sort_by(|a, b| {
                                b.name
                                    .len()
                                    .cmp(&a.name.len())
                                    .then_with(|| a.name.cmp(&b.name))
                            });
                            globs
                                .into_iter()
                                .find(|r| wildmatch::WildMatch::new(&r.name).matches(&model_ref))
                        });

                if let Some(route) = matched_route {
                    route
                        .targets
                        .iter()
                        .filter(|t| {
                            snap.providers
                                .get(&t.provider_id)
                                .is_some_and(|p| p.enabled)
                        })
                        .filter_map(|t| estimate_cost_usd(&snap, &t.provider_id, &t.model, u))
                        .fold(0.0_f64, f64::max)
                } else if let Some((pid, model)) = model_ref.split_once('/') {
                    estimate_cost_usd(&snap, pid, model, u).unwrap_or(0.0)
                } else {
                    snap.providers
                        .values()
                        .filter(|p| p.enabled && p.models.iter().any(|m| m == &model_ref))
                        .filter_map(|p| estimate_cost_usd(&snap, &p.id, &model_ref, u))
                        .fold(0.0_f64, f64::max)
                }
            })
            .unwrap_or(0.0);

        (est_tokens, est_usd)
    }
}

#[async_trait]
impl Plugin for BudgetPlugin {
    fn name(&self) -> &'static str {
        "budget"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        let reservation = if let Some(ref prof) = cx.key_profile {
            let (est_tokens, est_usd) = self.estimate_reservation(cx);
            let (warning, guard) = self.tracker.reserve_client_limits_guard(
                &cx.request_id,
                prof,
                est_tokens,
                est_usd,
            )?;
            Some((prof.name.clone(), warning, guard))
        } else {
            None
        };
        if let Some((key_name, warning, guard)) = reservation {
            cx.add_drop_guard(guard);
            if let Some(warning_msg) = warning {
                warn!(key = %key_name, "budget warning: {warning_msg}");
                cx.response_headers
                    .insert("x-rrouter-budget-warning".to_string(), warning_msg);
            }
        }
        Ok(PluginAction::Continue)
    }

    async fn on_client_end(&self, cx: &ClientContext, _result: &Result<(), Fault>) {
        if cx.budget_reconciled {
            return;
        }
        if cx.metadata.get("exact_cache_hit").is_some_and(|v| v == "1") {
            self.tracker.release_reservation(&cx.request_id);
            return;
        }
        let tokens = cx.usage.map(|u| u.total_tokens()).unwrap_or(0);
        self.tracker.reconcile_usage(
            &cx.request_id,
            cx.key_profile.as_ref().map(|p| p.key_id.as_str()),
            cx.provider_key_id.as_deref(),
            tokens,
            cx.estimated_cost_usd,
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use rrouter_core::BootConfig;
    use rrouter_store::SecretCipher;

    #[test]
    fn daily_and_monthly_token_limits_warn_at_80_and_stop_at_100() {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
        let tracker = BudgetTracker::new(&store);
        let profile = KeyProfile {
            key_id: "tok-key".into(),
            name: "tok-client".into(),
            daily_token_limit: Some(1000),
            monthly_token_limit: Some(5000),
            ..KeyProfile::default()
        };

        assert!(tracker.check_client_limits(&profile).unwrap().is_none());

        tracker.record_usage(Some("tok-key"), None, 800, None);
        let warn = tracker.check_client_limits(&profile).unwrap().unwrap();
        assert!(warn.contains("daily tokens at 80.0%"), "{warn}");

        tracker.record_usage(Some("tok-key"), None, 200, None);
        let err = tracker.check_client_limits(&profile).unwrap_err();
        assert_eq!(err.status.as_u16(), 429);
        assert!(err.message.contains("daily token limit"), "{}", err.message);
    }

    #[tokio::test]
    async fn dropped_context_and_panic_release_budget_reservation() {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
        let tracker = BudgetTracker::new(&store);
        let plugin = BudgetPlugin::with_store(tracker.clone(), store.clone());

        let profile = KeyProfile {
            key_id: "abort-key".into(),
            name: "abort-client".into(),
            daily_token_limit: Some(100),
            ..KeyProfile::default()
        };

        // Simulate a request that reserves ~95 tokens, then is dropped without on_client_end
        {
            let mut req = rrouter_core::ChatRequest {
                model: "mock/ok".into(),
                ..rrouter_core::ChatRequest::default()
            };
            req.options.max_output_tokens = Some(90);
            let mut cx = ClientContext::new(
                rrouter_core::ApiFormat::OpenAiChat,
                "/v1/chat/completions",
                req,
                Some(profile.clone()),
                None,
            );
            plugin.on_client(&mut cx).await.unwrap();
            // Drop cx without calling on_client_end (simulates client abort or panic)
        }

        // Next request on the same 100-token key must NOT be stuck at 429
        let mut req2 = rrouter_core::ChatRequest {
            model: "mock/ok".into(),
            ..rrouter_core::ChatRequest::default()
        };
        req2.options.max_output_tokens = Some(50);
        let mut cx2 = ClientContext::new(
            rrouter_core::ApiFormat::OpenAiChat,
            "/v1/chat/completions",
            req2,
            Some(profile.clone()),
            None,
        );
        plugin
            .on_client(&mut cx2)
            .await
            .expect("reservation must be released when prior ClientContext is dropped");
        drop(cx2);

        // Also verify RAII Drop guard releases on panic unwind
        let panic_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let (_warn, _guard) = tracker
                .reserve_client_limits_guard("panic-req", &profile, 95, 0.0)
                .unwrap();
            panic!("simulated panic while request holds reservation");
        }));
        assert!(panic_res.is_err());

        // Reservation held by panicked scope must now be released
        let (_warn, guard_after_panic) = tracker
            .reserve_client_limits_guard("after-panic-req", &profile, 95, 0.0)
            .expect("reservation must be released on panic unwind");
        guard_after_panic.release();
    }

    #[test]
    fn usd_monthly_tpm_and_provider_key_quota_limits_enforced() {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
        let tracker = BudgetTracker::new(&store);

        // 1. Daily USD budget
        let daily_usd_prof = KeyProfile {
            key_id: "usd-daily".into(),
            name: "usd-daily".into(),
            daily_budget_usd: Some(1.0),
            ..KeyProfile::default()
        };
        tracker.record_usage(Some("usd-daily"), None, 10, Some(0.85));
        let warn = tracker
            .check_client_limits(&daily_usd_prof)
            .unwrap()
            .unwrap();
        assert!(warn.contains("daily budget at 85.0%"), "{warn}");
        tracker.record_usage(Some("usd-daily"), None, 10, Some(0.15));
        let err = tracker.check_client_limits(&daily_usd_prof).unwrap_err();
        assert_eq!(err.status.as_u16(), 429);
        assert!(
            err.message.contains("daily budget limit"),
            "{}",
            err.message
        );

        // 2. Monthly USD budget
        let monthly_usd_prof = KeyProfile {
            key_id: "usd-monthly".into(),
            name: "usd-monthly".into(),
            monthly_budget_usd: Some(10.0),
            ..KeyProfile::default()
        };
        tracker.record_usage(Some("usd-monthly"), None, 10, Some(8.5));
        let warn = tracker
            .check_client_limits(&monthly_usd_prof)
            .unwrap()
            .unwrap();
        assert!(warn.contains("monthly budget at 85.0%"), "{warn}");
        tracker.record_usage(Some("usd-monthly"), None, 10, Some(1.5));
        let err = tracker.check_client_limits(&monthly_usd_prof).unwrap_err();
        assert_eq!(err.status.as_u16(), 429);
        assert!(
            err.message.contains("monthly budget limit"),
            "{}",
            err.message
        );

        // 3. Monthly token limit
        let monthly_tok_prof = KeyProfile {
            key_id: "tok-monthly".into(),
            name: "tok-monthly".into(),
            monthly_token_limit: Some(500),
            ..KeyProfile::default()
        };
        tracker.record_usage(Some("tok-monthly"), None, 400, None);
        let warn = tracker
            .check_client_limits(&monthly_tok_prof)
            .unwrap()
            .unwrap();
        assert!(warn.contains("monthly tokens at 80.0%"), "{warn}");
        tracker.record_usage(Some("tok-monthly"), None, 100, None);
        let err = tracker.check_client_limits(&monthly_tok_prof).unwrap_err();
        assert_eq!(err.status.as_u16(), 429);
        assert!(
            err.message.contains("monthly token limit"),
            "{}",
            err.message
        );

        // 4. TPM limit
        let tpm_prof = KeyProfile {
            key_id: "tpm-key".into(),
            name: "tpm-key".into(),
            tpm_limit: 200,
            ..KeyProfile::default()
        };
        tracker.record_usage(Some("tpm-key"), None, 150, None);
        // 150 + 60 > 200 -> 429 rate limited
        let err = tracker
            .reserve_client_limits("req-tpm-over", &tpm_prof, 60, 0.0)
            .unwrap_err();
        assert_eq!(err.status.as_u16(), 429);
        assert!(err.message.contains("token rate limit"), "{}", err.message);

        // 5. Provider key quota_limit_usd
        let pk = ProviderKeyRecord {
            id: "pk-1".into(),
            provider_id: "openai".into(),
            label: "k1".into(),
            secret_ref: "env:K".into(),
            secret_hash: "h".into(),
            last4: "1234".into(),
            priority: 1,
            weight: 1,
            rpm_limit: 0,
            tpm_limit: 0,
            quota_limit_usd: Some(2.5),
            status: rrouter_core::ProviderKeyStatus::Active,
            disable_reason: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        assert!(!tracker.is_provider_key_over_quota(&pk));
        tracker.record_usage(None, Some("pk-1"), 100, Some(2.0));
        assert!(!tracker.is_provider_key_over_quota(&pk));
        tracker.record_usage(None, Some("pk-1"), 100, Some(0.5));
        assert!(tracker.is_provider_key_over_quota(&pk));
    }

    #[test]
    fn carbon_f14_provider_key_spent_usd_and_monthly_aggregates_survive_usage_log_pruning() {
        let dir = std::env::temp_dir().join(format!("rrouter-f14-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("f14.db");
        let boot = BootConfig {
            db_path: db_path.to_string_lossy().into_owned(),
            log_retention_days: 1,
            ..BootConfig::default()
        };
        let cipher = SecretCipher::from_passphrase("f14-master");
        let store = GatewayStore::open(&boot, cipher.clone()).unwrap();
        store
            .upsert_provider(
                rrouter_core::ProviderConfig {
                    id: "p_f14".into(),
                    name: "p_f14".into(),
                    base_url: "https://api.openai.com/v1".into(),
                    ..rrouter_core::ProviderConfig::default()
                },
                None,
            )
            .unwrap();
        store
            .import_bulk_provider_keys(
                "p_f14",
                "k1, sk-f14-key-1111\n",
                rrouter_store::BulkKeyImportOptions {
                    quota_limit_usd: Some(5.0),
                    ..Default::default()
                },
            )
            .unwrap();
        let pk = store.list_provider_keys("p_f14")[0].clone();
        let ck = store
            .create_client_key(KeyProfile {
                name: "f14-client".into(),
                monthly_budget_usd: Some(10.0),
                monthly_token_limit: Some(1000),
                ..KeyProfile::default()
            })
            .unwrap();

        let tracker = BudgetTracker::new(&store);
        // Record spend directly via BudgetTracker (even if usage_log was dropped or pruned!)
        tracker.record_usage(
            Some(&ck.record.profile.key_id),
            Some(&pk.id),
            600,
            Some(6.0),
        );
        // Wait briefly for worker write, then prune old logs
        std::thread::sleep(Duration::from_millis(50));
        store.prune_old_logs().unwrap();

        // Simulate restart: new BudgetTracker seeded from store
        let tracker2 = BudgetTracker::new(&store);
        assert!(
            tracker2.is_provider_key_over_quota(&pk),
            "provider key lifetime spent_usd ($6 >= $5) must survive usage_log absence/pruning & restart (got {})",
            tracker2.provider_key_spend(&pk.id)
        );
        let statuses = tracker2.client_budget_statuses(&store.snapshot());
        let st = statuses
            .iter()
            .find(|s| s.key_id == ck.record.profile.key_id)
            .unwrap();
        assert!(
            st.monthly_spent_usd >= 5.99 && st.monthly_tokens_used >= 600,
            "monthly client aggregates must survive usage_log deletion & restart (got usd={}, tok={})",
            st.monthly_spent_usd,
            st.monthly_tokens_used
        );

        drop(tracker2);
        drop(tracker);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
