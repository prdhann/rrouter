use super::{ResolvedRoute, RouteSimulationResult, RoutingEngine, SimulatedCandidate};
use rrouter_core::{
    ConfigSnapshot, Fault, GatewayResult, KeyProfile, PickStrategy, ProviderKeyStatus, RouteConfig,
    RouteTarget,
};
use std::time::Instant;
use wildmatch::WildMatch;

impl RoutingEngine {
    pub fn simulate_route(
        &self,
        requested_model: &str,
        key_profile: Option<&KeyProfile>,
        has_images: bool,
        session_id: Option<&str>,
    ) -> GatewayResult<RouteSimulationResult> {
        let resolved =
            self.resolve_route_with_session(requested_model, key_profile, has_images, session_id)?;
        let snap = self.store.snapshot();
        let adapter_enabled = resolved
            .route_config
            .as_ref()
            .is_some_and(|r| r.vision_adapter.enabled);

        let candidates = resolved
            .targets
            .iter()
            .enumerate()
            .map(|(idx, t)| {
                let in_cooldown = self.is_cooled_down(&t.provider_id);
                let supports_vision = snap.model_supports_vision(&t.provider_id, &t.model);
                let price = snap
                    .find_price(&t.provider_id, &t.model)
                    .map(|p| p.input_per_million + p.output_per_million);
                let active_keys_available = snap
                    .provider_keys
                    .get(&t.provider_id)
                    .map(|keys| {
                        keys.iter()
                            .filter(|k| {
                                k.status == ProviderKeyStatus::Active
                                    && !self
                                        .budget
                                        .as_ref()
                                        .is_some_and(|b| b.is_provider_key_over_quota(k))
                            })
                            .count()
                    })
                    .unwrap_or(0);
                SimulatedCandidate {
                    rank: idx + 1,
                    provider_id: t.provider_id.clone(),
                    model: t.model.clone(),
                    tier: t.tier.max(1),
                    healthy: !in_cooldown,
                    in_cooldown,
                    estimated_price_per_1m_usd: price,
                    ewma_ttfb_ms: self.ewma_ttfb_ms(&t.provider_id),
                    supports_vision,
                    vision_adapter_would_run: has_images && !supports_vision && adapter_enabled,
                    active_keys_available,
                }
            })
            .collect();

        Ok(RouteSimulationResult {
            requested_model: requested_model.to_string(),
            matched_route: resolved.route_name,
            match_kind: resolved.match_kind,
            pick_strategy: resolved.pick,
            sticky_applied: resolved.sticky_applied,
            tries: resolved.tries,
            candidates,
        })
    }

    pub fn resolve_route(
        &self,
        requested_model: &str,
        key_profile: Option<&KeyProfile>,
        has_images: bool,
    ) -> GatewayResult<ResolvedRoute> {
        self.resolve_route_with_session(requested_model, key_profile, has_images, None)
    }

    pub fn resolve_route_with_session(
        &self,
        requested_model: &str,
        key_profile: Option<&KeyProfile>,
        has_images: bool,
        session_id: Option<&str>,
    ) -> GatewayResult<ResolvedRoute> {
        let snap = self.store.snapshot();
        let mut model_ref = requested_model.trim().to_string();
        if model_ref.is_empty() {
            if let Some(def) = key_profile.and_then(|p| p.default_route.as_ref()) {
                model_ref = def.clone();
            }
        }
        if model_ref.is_empty() {
            return Err(Fault::bad_request("missing `model` or default route"));
        }

        if let Some(prof) = key_profile {
            if !prof.allowed_routes.is_empty() {
                let allowed = prof
                    .allowed_routes
                    .iter()
                    .any(|pat| pat == &model_ref || WildMatch::new(pat).matches(&model_ref));
                if !allowed {
                    return Err(Fault::forbidden(format!(
                        "key `{}` is not permitted to access route `{model_ref}`",
                        prof.name
                    )));
                }
            }
        }

        let mut is_exact_route = false;
        let matched_route = if let Some(exact) = snap.routes.get(&model_ref).filter(|r| r.enabled) {
            is_exact_route = true;
            Some(exact.clone())
        } else {
            let mut globs: Vec<&RouteConfig> = snap
                .routes
                .values()
                .filter(|r| r.enabled && (r.name.contains('*') || r.name.contains('?')))
                .collect();
            globs.sort_by(|a, b| {
                b.name
                    .len()
                    .cmp(&a.name.len())
                    .then_with(|| a.name.cmp(&b.name))
            });
            globs
                .into_iter()
                .find(|r| WildMatch::new(&r.name).matches(&model_ref))
                .cloned()
        };

        let (
            route_name,
            match_kind,
            route_config,
            raw_targets,
            pick,
            tries,
            retry_count,
            retry_backoff_ms,
            hedge_delay_ms,
        ) = if let Some(rc) = matched_route {
            let tries = if rc.tries == 0 {
                rc.targets.len().max(1)
            } else {
                rc.tries
            };
            (
                rc.name.clone(),
                if is_exact_route {
                    "exact_route"
                } else {
                    "glob_route"
                },
                Some(rc.clone()),
                rc.targets.clone(),
                rc.pick,
                tries,
                rc.retry_count,
                rc.retry_backoff_ms,
                rc.hedge_delay_ms.filter(|&d| d > 0),
            )
        } else if let Some((pid, m)) = model_ref.split_once('/') {
            let Some(provider) = snap.providers.get(pid).filter(|p| p.enabled) else {
                return Err(Fault::not_found(format!(
                    "provider `{pid}` not found or disabled"
                )));
            };
            rrouter_core::validate_model_identifier(
                m,
                provider.format == rrouter_core::ApiFormat::Gemini,
            )?;
            (
                model_ref.clone(),
                "direct_provider_model",
                None,
                vec![RouteTarget {
                    provider_id: pid.to_string(),
                    model: m.to_string(),
                    ..RouteTarget::default()
                }],
                PickStrategy::Ordered,
                1,
                1,
                300,
                None,
            )
        } else {
            let mut candidates = Vec::new();
            for p in snap.providers.values().filter(|p| p.enabled) {
                if p.models.iter().any(|m| m == &model_ref) {
                    candidates.push(RouteTarget {
                        provider_id: p.id.clone(),
                        model: model_ref.clone(),
                        ..RouteTarget::default()
                    });
                }
            }
            if candidates.is_empty() {
                return Err(Fault::not_found(format!(
                    "no route or provider found for model `{model_ref}`"
                )));
            }
            candidates.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));
            let len = candidates.len();
            (
                model_ref.clone(),
                "model_lookup",
                None,
                candidates,
                PickStrategy::Ordered,
                len,
                1,
                300,
                None,
            )
        };

        let mut targets: Vec<RouteTarget> = raw_targets
            .into_iter()
            .filter(|t| {
                snap.providers
                    .get(&t.provider_id)
                    .is_some_and(|p| p.enabled)
            })
            .collect();

        if targets.is_empty() {
            return Err(Fault::not_found(format!(
                "route `{route_name}` has no enabled provider targets"
            )));
        }

        self.order_targets(&snap, &mut targets, pick, has_images);

        let mut sticky_applied = false;
        if route_config.as_ref().is_some_and(|r| r.sticky_session) {
            if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
                let key = format!("{route_name}:{sid}");
                let pinned_opt = {
                    let mut map = self.sticky_sessions.write();
                    map.get(&key, Instant::now())
                        .filter(|t| !self.is_cooled_down(&t.provider_id))
                };
                if let Some(pinned) = pinned_opt {
                    if let Some(pos) = targets.iter().position(|t| {
                        t.provider_id == pinned.provider_id && t.model == pinned.model
                    }) {
                        if pos > 0 {
                            targets[0..=pos].rotate_right(1);
                        }
                        sticky_applied = true;
                    }
                }
            }
        }

        Ok(ResolvedRoute {
            route_name,
            match_kind,
            route_config,
            targets,
            pick,
            sticky_applied,
            tries,
            retry_count,
            retry_backoff_ms,
            hedge_delay_ms,
        })
    }

    fn order_targets(
        &self,
        snap: &ConfigSnapshot,
        targets: &mut [RouteTarget],
        pick: PickStrategy,
        has_images: bool,
    ) {
        let indexed: Vec<(usize, RouteTarget)> = targets.iter().cloned().enumerate().collect();
        let mut scored: Vec<(bool, bool, u8, f64, usize, RouteTarget)> = indexed
            .into_iter()
            .map(|(orig_idx, t)| {
                let cooled = self.is_cooled_down(&t.provider_id);
                let prefer_non_vision_penalty =
                    has_images && !snap.model_supports_vision(&t.provider_id, &t.model);
                let tier = t.tier.max(1);
                let metric = match pick {
                    PickStrategy::Ordered => orig_idx as f64,
                    PickStrategy::Cheapest => snap
                        .find_price(&t.provider_id, &t.model)
                        .map(|p| p.input_per_million + p.output_per_million)
                        .unwrap_or(f64::INFINITY),
                    PickStrategy::Fastest => self.ewma_ttfb_ms(&t.provider_id).unwrap_or(0.0),
                };
                (cooled, prefer_non_vision_penalty, tier, metric, orig_idx, t)
            })
            .collect();

        scored.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
                .then_with(|| a.3.total_cmp(&b.3))
                .then_with(|| a.4.cmp(&b.4))
        });

        for (slot, (_, _, _, _, _, t)) in targets.iter_mut().zip(scored) {
            *slot = t;
        }
    }
}
