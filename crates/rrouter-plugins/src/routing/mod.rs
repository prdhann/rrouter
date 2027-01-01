mod chat;
mod resolve;
mod state;
mod stream;

use parking_lot::RwLock;
use rrouter_core::{
    Fault, GatewayResult, KeyProfile, PickStrategy, ProviderConfig, RouteConfig, RouteTarget,
};
use rrouter_store::GatewayStore;
use rrouter_upstream::UpstreamClient;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::budget::BudgetTracker;
use crate::key_runtime::ProviderKeyPoolManager;

pub use state::KeyRateLimiter;
#[cfg(test)]
use state::MAX_STICKY_SESSIONS;
pub(crate) use state::{ProviderHealthInternal, StickySessionMap};

#[derive(Debug, Clone)]
pub struct ResolvedRoute {
    pub route_name: String,
    pub match_kind: &'static str,
    pub route_config: Option<RouteConfig>,
    pub targets: Vec<RouteTarget>,
    pub pick: PickStrategy,
    pub sticky_applied: bool,
    pub tries: usize,
    pub retry_count: usize,
    pub retry_backoff_ms: u64,
    pub hedge_delay_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SimulatedCandidate {
    pub rank: usize,
    pub provider_id: String,
    pub model: String,
    pub tier: u8,
    pub healthy: bool,
    pub in_cooldown: bool,
    pub estimated_price_per_1m_usd: Option<f64>,
    pub ewma_ttfb_ms: Option<f64>,
    pub supports_vision: bool,
    pub vision_adapter_would_run: bool,
    pub active_keys_available: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct RouteSimulationResult {
    pub requested_model: String,
    pub matched_route: String,
    pub match_kind: &'static str,
    pub pick_strategy: PickStrategy,
    pub sticky_applied: bool,
    pub tries: usize,
    pub candidates: Vec<SimulatedCandidate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderHealthStatus {
    pub provider_id: String,
    pub healthy: bool,
    pub misconfigured: bool,
    pub cooldown_remaining_secs: u64,
    pub consecutive_failures: u32,
    pub total_requests: u64,
    pub total_failures: u64,
    pub ewma_ttfb_ms: Option<f64>,
    pub last_error: Option<String>,
}

#[derive(Debug)]
pub struct RoutingEngine {
    store: Arc<GatewayStore>,
    upstream: UpstreamClient,
    key_pools: Arc<ProviderKeyPoolManager>,
    budget: Option<Arc<BudgetTracker>>,
    health: RwLock<HashMap<String, ProviderHealthInternal>>,
    sticky_sessions: RwLock<StickySessionMap>,
    global_semaphore: Arc<Semaphore>,
    key_limiter: KeyRateLimiter,
    default_anthropic_max_tokens: u64,
}

#[derive(Debug)]
pub struct ExecutionPermits {
    _global: OwnedSemaphorePermit,
    _key: Option<OwnedSemaphorePermit>,
}

impl RoutingEngine {
    pub fn new(
        store: Arc<GatewayStore>,
        upstream: UpstreamClient,
        max_global_concurrency: usize,
    ) -> Self {
        Self::with_key_pools(
            store,
            upstream,
            max_global_concurrency,
            Arc::new(ProviderKeyPoolManager::new()),
        )
    }

    pub fn with_key_pools(
        store: Arc<GatewayStore>,
        upstream: UpstreamClient,
        max_global_concurrency: usize,
        key_pools: Arc<ProviderKeyPoolManager>,
    ) -> Self {
        Self::with_key_pools_and_budget(store, upstream, max_global_concurrency, key_pools, None)
    }

    pub fn with_key_pools_and_budget(
        store: Arc<GatewayStore>,
        upstream: UpstreamClient,
        max_global_concurrency: usize,
        key_pools: Arc<ProviderKeyPoolManager>,
        budget: Option<Arc<BudgetTracker>>,
    ) -> Self {
        Self {
            store,
            upstream,
            key_pools,
            budget,
            health: RwLock::new(HashMap::new()),
            sticky_sessions: RwLock::new(StickySessionMap::default()),
            global_semaphore: Arc::new(Semaphore::new(max_global_concurrency.max(1))),
            key_limiter: KeyRateLimiter::default(),
            default_anthropic_max_tokens: 4096,
        }
    }

    pub fn with_default_anthropic_max_tokens(mut self, max_tokens: u64) -> Self {
        self.default_anthropic_max_tokens = max_tokens.max(1);
        self
    }

    fn effective_anthropic_default_max_tokens(&self, provider: &ProviderConfig) -> u64 {
        provider
            .default_max_tokens
            .unwrap_or(self.default_anthropic_max_tokens)
            .max(1)
    }

    pub fn key_pools(&self) -> &Arc<ProviderKeyPoolManager> {
        &self.key_pools
    }

    pub fn acquire_global_permit(&self) -> GatewayResult<OwnedSemaphorePermit> {
        self.global_semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                Fault::rate_limited(
                    "gateway global concurrency limit reached",
                    Some(Duration::from_secs(1)),
                )
            })
    }

    pub fn acquire_key_permit(
        &self,
        profile: &KeyProfile,
    ) -> GatewayResult<Option<OwnedSemaphorePermit>> {
        self.key_limiter.check_and_acquire(profile)
    }

    pub fn acquire_execution_permits(
        &self,
        profile: Option<&KeyProfile>,
    ) -> GatewayResult<ExecutionPermits> {
        let global = self.acquire_global_permit()?;
        let key = match profile {
            Some(prof) => self.acquire_key_permit(prof)?,
            None => None,
        };
        Ok(ExecutionPermits {
            _global: global,
            _key: key,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rrouter_core::{
        ApiFormat, BootConfig, ModelFlags, ModelPrice, ProviderConfig, VendorPreset,
        VisionAdapterConfig,
    };
    use rrouter_store::SecretCipher;
    use std::time::{Duration, Instant};

    fn setup_store() -> Arc<GatewayStore> {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            allowed_base_url_hosts: vec!["127.0.0.1".into()],
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
        for (id, base) in [
            ("p_fast", "http://127.0.0.1:1"),
            ("p_cheap", "http://127.0.0.1:2"),
        ] {
            store
                .upsert_provider(
                    ProviderConfig {
                        id: id.into(),
                        name: id.into(),
                        preset: VendorPreset::OpenAi,
                        format: ApiFormat::OpenAiChat,
                        base_url: base.into(),
                        models: vec!["m1".into()],
                        ..ProviderConfig::default()
                    },
                    None,
                )
                .unwrap();
        }
        store
            .upsert_price(ModelPrice {
                provider_id: "p_cheap".into(),
                model: "m1".into(),
                input_per_million: 0.1,
                output_per_million: 0.2,
                ..ModelPrice::default()
            })
            .unwrap();
        store
            .upsert_price(ModelPrice {
                provider_id: "p_fast".into(),
                model: "m1".into(),
                input_per_million: 5.0,
                output_per_million: 15.0,
                ..ModelPrice::default()
            })
            .unwrap();
        store
    }

    #[test]
    fn cheapest_fastest_glob_and_key_restrictions() {
        let store = setup_store();
        store
            .upsert_route(RouteConfig {
                name: "cheap-*".into(),
                description: "Glob cheapest".into(),
                targets: vec![
                    RouteTarget {
                        provider_id: "p_fast".into(),
                        model: "m1".into(),
                        ..RouteTarget::default()
                    },
                    RouteTarget {
                        provider_id: "p_cheap".into(),
                        model: "m1".into(),
                        ..RouteTarget::default()
                    },
                ],
                pick: PickStrategy::Cheapest,
                tries: 2,
                retry_count: 0,
                retry_backoff_ms: 50,
                vision_adapter: VisionAdapterConfig::default(),
                ..RouteConfig::default()
            })
            .unwrap();

        let upstream = UpstreamClient::new().unwrap();
        let engine = RoutingEngine::new(store.clone(), upstream, 16);

        let resolved = engine.resolve_route("cheap-test", None, false).unwrap();
        assert_eq!(resolved.targets[0].provider_id, "p_cheap");

        let prof = KeyProfile {
            key_id: "k1".into(),
            name: "restricted".into(),
            allowed_routes: vec!["only-coder".into()],
            rpm_limit: 2,
            max_concurrency: 1,
            ..KeyProfile::default()
        };
        let err = engine
            .resolve_route("cheap-test", Some(&prof), false)
            .unwrap_err();
        assert_eq!(err.status, http::StatusCode::FORBIDDEN);

        let _p1 = engine.acquire_key_permit(&prof).unwrap();
        drop(_p1);
        let _p2 = engine.acquire_key_permit(&prof).unwrap();
        drop(_p2);
        let err3 = engine.acquire_key_permit(&prof).unwrap_err();
        assert_eq!(err3.status, http::StatusCode::TOO_MANY_REQUESTS);

        store
            .upsert_model_flags(ModelFlags {
                provider_id: "p_fast".into(),
                model: "m1".into(),
                supports_vision: true,
                supports_tools: true,
                supports_reasoning: false,
                free_tier_data_policy: false,
            })
            .unwrap();
        let vis_resolved = engine.resolve_route("cheap-test", None, true).unwrap();
        assert_eq!(vis_resolved.targets[0].provider_id, "p_fast");
    }

    #[test]
    fn f28_sticky_sessions_enforce_hard_capacity_and_ttl_eviction() {
        let store = setup_store();
        store
            .upsert_route(RouteConfig {
                name: "sticky-r".into(),
                targets: vec![
                    RouteTarget {
                        provider_id: "p_fast".into(),
                        model: "m1".into(),
                        ..RouteTarget::default()
                    },
                    RouteTarget {
                        provider_id: "p_cheap".into(),
                        model: "m1".into(),
                        ..RouteTarget::default()
                    },
                ],
                sticky_session: true,
                sticky_ttl_secs: 3600,
                ..RouteConfig::default()
            })
            .unwrap();

        let upstream = UpstreamClient::new().unwrap();
        let engine = RoutingEngine::new(store, upstream, 16);
        let resolved = engine.resolve_route("sticky-r", None, false).unwrap();
        let target = resolved.targets[0].clone();

        // Simulate 6,000 unique client-chosen session IDs with a long TTL (1h)
        for i in 0..6000 {
            let sid = format!("attacker-session-{i}");
            engine.record_sticky_binding(&resolved, Some(&sid), &target);
        }

        let len = engine.sticky_sessions.read().len();
        assert!(
            len <= MAX_STICKY_SESSIONS,
            "sticky_sessions map grew unbounded to {len} entries (> {MAX_STICKY_SESSIONS} hard cap)"
        );

        // Verify direct StickySessionMap TTL expiry + LRU eviction behavior
        let mut small = StickySessionMap::new(4);
        let t0 = Instant::now();
        let long_exp = t0 + Duration::from_secs(3600);
        let short_exp = t0 + Duration::from_millis(1);
        small.insert("k0".into(), target.clone(), long_exp, t0);
        small.insert("k1".into(), target.clone(), long_exp, t0);
        small.insert("k2".into(), target.clone(), long_exp, t0);
        small.insert("k3".into(), target.clone(), short_exp, t0);
        // Touch k0 so it is most recently used
        assert!(small.get("k0", t0).is_some());
        // Insert k4 after k3 expired -> expired k3 is pruned, k0/k1/k2 stay
        let t1 = t0 + Duration::from_millis(5);
        small.insert("k4".into(), target.clone(), long_exp, t1);
        assert_eq!(small.len(), 4);
        assert!(small.get("k3", t1).is_none());
        assert!(small.get("k0", t1).is_some());
        // Insert k5 when all 4 are unexpired -> LRU (k1) evicted, k0 retained
        small.insert("k5".into(), target, long_exp, t1);
        assert!(small.len() <= 4);
        assert!(small.get("k1", t1).is_none());
        assert!(small.get("k0", t1).is_some());
    }
}
