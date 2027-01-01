use super::{ExecutionPermits, ResolvedRoute, RoutingEngine};
use rand::Rng;
use rrouter_core::{
    AssembledResponse, ClientContext, Fault, GatewayResult, Plugin, ProviderConfig,
    ProviderContext, RequestOutcome, RouteTarget,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::warn;

use crate::key_runtime::PickOutcome;
use crate::pricing::estimate_hedge_lost_cost_usd;

impl RoutingEngine {
    pub async fn execute_chat(
        &self,
        cx: &mut ClientContext,
        plugins: &[Arc<dyn Plugin>],
    ) -> GatewayResult<AssembledResponse> {
        let permits = self.acquire_execution_permits(cx.key_profile.as_ref())?;
        self.execute_chat_with_permits(cx, plugins, permits).await
    }

    pub async fn execute_chat_with_permits(
        &self,
        cx: &mut ClientContext,
        plugins: &[Arc<dyn Plugin>],
        _permits: ExecutionPermits,
    ) -> GatewayResult<AssembledResponse> {
        let session_key = cx.session_id.clone().or_else(|| cx.request.user.clone());
        let resolved = self.resolve_route_with_session(
            &cx.request.model,
            cx.key_profile.as_ref(),
            cx.request.has_images(),
            session_key.as_deref(),
        )?;
        cx.resolved_route = Some(resolved.route_name.clone());
        cx.targets = resolved.targets.clone();

        if let Some(delay_ms) = resolved.hedge_delay_ms {
            if resolved.targets.len() >= 2 {
                return self
                    .execute_hedged_chat(cx, &resolved, plugins, Duration::from_millis(delay_ms))
                    .await;
            }
        }

        let max_targets = resolved.tries.min(resolved.targets.len());
        let mut last_err: Option<Fault> = None;

        for (idx, target) in resolved.targets.iter().take(max_targets).enumerate() {
            match self
                .attempt_chat_with_retry(cx, target, &resolved, plugins, idx)
                .await
            {
                Ok((resp, ttfb, vision_used, used_key_id)) => {
                    if let Some(pinned) =
                        self.record_sticky_binding(&resolved, session_key.as_deref(), target)
                    {
                        cx.response_headers
                            .insert("x-rrouter-sticky-target".to_string(), pinned);
                    }
                    cx.final_provider_id = Some(target.provider_id.clone());
                    self.attach_dropped_params_header(cx, &target.provider_id);
                    cx.provider_key_id = used_key_id;
                    cx.final_model = Some(target.model.clone());
                    cx.ttfb_ms = Some(ttfb);
                    cx.usage = resp.usage;
                    cx.vision_adapter_used = vision_used;
                    cx.status_code = 200;
                    cx.outcome = if idx == 0 {
                        RequestOutcome::Ok
                    } else {
                        RequestOutcome::FallbackOk
                    };
                    return Ok(resp);
                }
                Err(fault) => {
                    last_err = Some(fault.clone());
                    if !fault.allows_fallback() {
                        cx.status_code = fault.status.as_u16();
                        cx.outcome = RequestOutcome::Error;
                        cx.error_code = Some(fault.code.clone());
                        return Err(fault);
                    }
                    warn!(
                        "target {}/{} failed ({}), falling back...",
                        target.provider_id, target.model, fault.code
                    );
                }
            }
        }

        let err = last_err.unwrap_or_else(|| Fault::internal("all route targets failed"));
        cx.status_code = err.status.as_u16();
        cx.outcome = RequestOutcome::Error;
        cx.error_code = Some(err.code.clone());
        Err(err)
    }

    async fn attempt_chat_with_retry(
        &self,
        cx: &mut ClientContext,
        target: &RouteTarget,
        resolved: &ResolvedRoute,
        plugins: &[Arc<dyn Plugin>],
        target_idx: usize,
    ) -> GatewayResult<(AssembledResponse, u64, bool, Option<String>)> {
        let snap = self.store.snapshot();
        let provider = snap
            .providers
            .get(&target.provider_id)
            .cloned()
            .ok_or_else(|| {
                Fault::not_found(format!("provider `{}` not found", target.provider_id))
            })?;

        let max_key_switches = snap
            .provider_keys
            .get(&provider.id)
            .map(|v| v.len().clamp(1, 32))
            .unwrap_or(1);
        let total_tries = 1 + resolved.retry_count;
        let mut tried_keys = HashSet::new();
        let mut last_fault: Option<Fault> = None;

        for _key_round in 0..max_key_switches {
            let current_snap = self.store.snapshot();
            let (selected_key_id, selected_secret_ref) = match self.key_pools.pick_key_for_model(
                &current_snap,
                &provider,
                &target.model,
                &tried_keys,
            ) {
                PickOutcome::Keyless => (
                    None,
                    (!provider.secret_ref.trim().is_empty()).then(|| provider.secret_ref.clone()),
                ),
                PickOutcome::Picked(pk) => {
                    tried_keys.insert(pk.key_id.clone());
                    (Some(pk.key_id), Some(pk.secret_ref))
                }
                PickOutcome::Exhausted => {
                    return Err(last_fault.unwrap_or_else(|| {
                        Fault::provider_status(
                            http::StatusCode::TOO_MANY_REQUESTS,
                            format!(
                                "all API keys for provider `{}` are unavailable",
                                provider.id
                            ),
                        )
                    }));
                }
            };

            let mut switch_to_next_key = false;

            for retry_i in 0..total_tries {
                cx.attempts += 1;
                let mut req_for_target = cx.request.clone();
                req_for_target.model = target.model.clone();
                if provider.format == rrouter_core::ApiFormat::Anthropic
                    && req_for_target.options.max_output_tokens.is_none()
                {
                    req_for_target.options.max_output_tokens =
                        Some(self.effective_anthropic_default_max_tokens(&provider));
                }
                let mut px = ProviderContext {
                    request_id: cx.request_id.clone(),
                    route_name: Some(resolved.route_name.clone()),
                    client_key_id: cx.key_profile.as_ref().map(|p| p.key_id.clone()),
                    client_key_name: cx.key_profile.as_ref().map(|p| p.name.clone()),
                    session_id: cx.session_id.clone(),
                    attempt_index: cx.attempts,
                    target: target.clone(),
                    provider: provider.clone(),
                    selected_key_id: selected_key_id.clone(),
                    selected_secret_ref: selected_secret_ref.clone(),
                    request: req_for_target,
                    headers: HashMap::new(),
                    ttfb_ms: None,
                    latency_ms: 0,
                    status_code: None,
                    hedge_lost: false,
                    vision_adapter_used: false,
                };

                let start = Instant::now();
                let mut hook_res = Ok(());
                for p in plugins {
                    if let Err(e) = p.on_provider(&mut px).await {
                        hook_res = Err(e);
                        break;
                    }
                }

                let call_res = match hook_res {
                    Ok(()) => {
                        cx.upstream_dispatched = true;
                        cx.final_provider_id = Some(provider.id.clone());
                        cx.final_model = Some(target.model.clone());
                        cx.provider_key_id = selected_key_id.clone();
                        self.upstream
                            .send_chat(&px.provider, &px.request, &px.headers)
                            .await
                    }
                    Err(e) => Err(e),
                };

                px.latency_ms = start.elapsed().as_millis() as u64;
                match call_res {
                    Ok((resp, ttfb)) => {
                        px.ttfb_ms = Some(ttfb);
                        px.status_code = Some(200);
                        if let (Some(ref kid), Some(u)) = (&px.selected_key_id, resp.usage) {
                            self.key_pools
                                .record_tokens(&provider.id, kid, u.total_tokens());
                        }
                        self.record_success(&provider.id, ttfb);
                        for p in plugins {
                            p.on_provider_end(&px, &Ok(())).await;
                        }
                        return Ok((resp, ttfb, px.vision_adapter_used, px.selected_key_id));
                    }
                    Err(fault) => {
                        px.status_code = Some(fault.status.as_u16());
                        for p in plugins {
                            p.on_provider_end(&px, &Err(fault.clone())).await;
                        }
                        last_fault = Some(fault.clone());

                        if let Some(ref kid) = selected_key_id {
                            if fault.triggers_cooldown() {
                                self.key_pools.record_rate_limit_for_model(
                                    &provider.id,
                                    kid,
                                    &target.model,
                                    fault.retry_after,
                                );
                                switch_to_next_key = true;
                                break;
                            }
                            if fault.is_provider_misconfigured() {
                                self.key_pools
                                    .record_auth_failure_for_model_async(
                                        &self.store,
                                        &provider.id,
                                        kid,
                                        &target.model,
                                        fault.status.as_u16(),
                                        &fault.message,
                                    )
                                    .await;
                                switch_to_next_key = true;
                                break;
                            }
                        }

                        if fault.kind == rrouter_core::FaultKind::Provider {
                            self.record_failure(&provider.id, &fault);
                        }
                        let is_last_retry = retry_i + 1 >= total_tries;
                        if !is_last_retry && fault.is_retryable() {
                            let base = resolved.retry_backoff_ms.max(50);
                            let jitter = rand::thread_rng().gen_range(0..=(base / 2).max(1));
                            let sleep_ms = base.saturating_mul(1u64 << retry_i.min(4)) + jitter;
                            tokio::time::sleep(Duration::from_millis(sleep_ms.min(10_000))).await;
                            continue;
                        }
                        if target_idx + 1 == resolved.targets.len()
                            && fault.status == http::StatusCode::NOT_FOUND
                        {
                            return Err(fault);
                        }
                        return Err(fault);
                    }
                }
            }

            if !switch_to_next_key {
                break;
            }
        }

        Err(last_fault.unwrap_or_else(|| Fault::internal("attempt failed")))
    }

    async fn execute_hedged_chat(
        &self,
        cx: &mut ClientContext,
        resolved: &ResolvedRoute,
        plugins: &[Arc<dyn Plugin>],
        hedge_delay: Duration,
    ) -> GatewayResult<AssembledResponse> {
        let t0 = resolved.targets[0].clone();
        let t1 = resolved.targets[1].clone();
        let snap = self.store.snapshot();
        let p0 = snap.providers.get(&t0.provider_id).cloned();
        let p1 = snap.providers.get(&t1.provider_id).cloned();

        let (Some(p0), Some(p1)) = (p0, p1) else {
            return Err(Fault::not_found("hedged provider not found"));
        };

        let req_id = cx.request_id.clone();
        let req_clone = cx.request.clone();
        let key_id = cx.key_profile.as_ref().map(|p| p.key_id.clone());
        let key_name = cx.key_profile.as_ref().map(|p| p.name.clone());
        let sess_id = cx.session_id.clone();
        let session_key = cx.session_id.clone().or_else(|| cx.request.user.clone());
        let picked_k0 = Arc::new(parking_lot::Mutex::new(None::<String>));
        let picked_k1 = Arc::new(parking_lot::Mutex::new(None::<String>));

        cx.attempts += 1;
        cx.upstream_dispatched = true;
        cx.final_provider_id = Some(p0.id.clone());
        cx.final_model = Some(t0.model.clone());
        let f0 = self.single_chat_call(
            &req_id,
            Some(&resolved.route_name),
            key_id.as_deref(),
            key_name.as_deref(),
            sess_id.as_deref(),
            &req_clone,
            &t0,
            &p0,
            plugins,
            Some(picked_k0.clone()),
        );
        tokio::pin!(f0);

        let early = tokio::select! {
            r = &mut f0 => Some(r),
            _ = tokio::time::sleep(hedge_delay) => None,
        };

        let (winner, result) = match early {
            Some(Ok(v)) => (0, Ok(v)),
            Some(Err(e0)) => {
                self.record_failure(&p0.id, &e0);
                if !e0.allows_fallback() {
                    return Err(e0);
                }
                cx.attempts += 1;
                let r = self
                    .single_chat_call(
                        &req_id,
                        Some(&resolved.route_name),
                        key_id.as_deref(),
                        key_name.as_deref(),
                        sess_id.as_deref(),
                        &req_clone,
                        &t1,
                        &p1,
                        plugins,
                        Some(picked_k1.clone()),
                    )
                    .await;
                (1, r)
            }
            None => {
                cx.attempts += 1;
                let f1 = self.single_chat_call(
                    &req_id,
                    Some(&resolved.route_name),
                    key_id.as_deref(),
                    key_name.as_deref(),
                    sess_id.as_deref(),
                    &req_clone,
                    &t1,
                    &p1,
                    plugins,
                    Some(picked_k1.clone()),
                );
                tokio::pin!(f1);

                tokio::select! {
                    r0 = &mut f0 => match r0 {
                        Ok(v) => {
                            let lost_kid = picked_k1.lock().clone();
                            self.log_hedge_lost(cx, &t1, lost_kid.as_deref());
                            (0, Ok(v))
                        }
                        Err(e0) => {
                            self.record_failure(&p0.id, &e0);
                            (1, f1.await)
                        }
                    },
                    r1 = &mut f1 => match r1 {
                        Ok(v) => {
                            let lost_kid = picked_k0.lock().clone();
                            self.log_hedge_lost(cx, &t0, lost_kid.as_deref());
                            (1, Ok(v))
                        }
                        Err(e1) => {
                            self.record_failure(&p1.id, &e1);
                            (0, f0.await)
                        }
                    },
                }
            }
        };

        let (target, provider) = if winner == 0 { (&t0, &p0) } else { (&t1, &p1) };
        match result {
            Ok((resp, ttfb, vision_used, used_key_id)) => {
                self.record_success(&provider.id, ttfb);
                if let Some(pinned) =
                    self.record_sticky_binding(resolved, session_key.as_deref(), target)
                {
                    cx.response_headers
                        .insert("x-rrouter-sticky-target".to_string(), pinned);
                }
                cx.final_provider_id = Some(target.provider_id.clone());
                self.attach_dropped_params_header(cx, &target.provider_id);
                cx.provider_key_id = used_key_id;
                cx.final_model = Some(target.model.clone());
                cx.ttfb_ms = Some(ttfb);
                cx.usage = resp.usage;
                cx.vision_adapter_used = vision_used;
                cx.status_code = 200;
                cx.outcome = if winner == 0 {
                    RequestOutcome::Ok
                } else {
                    RequestOutcome::FallbackOk
                };
                Ok(resp)
            }
            Err(e) => {
                self.record_failure(&provider.id, &e);
                cx.status_code = e.status.as_u16();
                cx.outcome = RequestOutcome::Error;
                cx.error_code = Some(e.code.clone());
                Err(e)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn single_chat_call(
        &self,
        request_id: &str,
        route_name: Option<&str>,
        client_key_id: Option<&str>,
        client_key_name: Option<&str>,
        session_id: Option<&str>,
        base_req: &rrouter_core::ChatRequest,
        target: &RouteTarget,
        provider: &ProviderConfig,
        plugins: &[Arc<dyn Plugin>],
        picked_key_out: Option<Arc<parking_lot::Mutex<Option<String>>>>,
    ) -> GatewayResult<(AssembledResponse, u64, bool, Option<String>)> {
        let snap = self.store.snapshot();
        let (selected_key_id, selected_secret_ref) =
            match self
                .key_pools
                .pick_key_for_model(&snap, provider, &target.model, &HashSet::new())
            {
                PickOutcome::Keyless => (
                    None,
                    (!provider.secret_ref.trim().is_empty()).then(|| provider.secret_ref.clone()),
                ),
                PickOutcome::Picked(pk) => (Some(pk.key_id), Some(pk.secret_ref)),
                PickOutcome::Exhausted => {
                    return Err(Fault::provider_status(
                        http::StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "all API keys for provider `{}` are unavailable",
                            provider.id
                        ),
                    ));
                }
            };
        if let Some(ref out) = picked_key_out {
            *out.lock() = selected_key_id.clone();
        }
        let mut req = base_req.clone();
        req.model = target.model.clone();
        if provider.format == rrouter_core::ApiFormat::Anthropic
            && req.options.max_output_tokens.is_none()
        {
            req.options.max_output_tokens =
                Some(self.effective_anthropic_default_max_tokens(provider));
        }
        let mut px = ProviderContext {
            request_id: request_id.to_string(),
            route_name: route_name.map(str::to_string),
            client_key_id: client_key_id.map(str::to_string),
            client_key_name: client_key_name.map(str::to_string),
            session_id: session_id.map(str::to_string),
            attempt_index: 1,
            target: target.clone(),
            provider: provider.clone(),
            selected_key_id,
            selected_secret_ref,
            request: req,
            headers: HashMap::new(),
            ttfb_ms: None,
            latency_ms: 0,
            status_code: None,
            hedge_lost: false,
            vision_adapter_used: false,
        };
        for p in plugins {
            p.on_provider(&mut px).await?;
        }
        let call_start = Instant::now();
        match self
            .upstream
            .send_chat(&px.provider, &px.request, &px.headers)
            .await
        {
            Ok((resp, ttfb)) => {
                px.ttfb_ms = Some(ttfb);
                px.latency_ms = call_start.elapsed().as_millis() as u64;
                px.status_code = Some(200);
                if let (Some(ref kid), Some(u)) = (&px.selected_key_id, resp.usage) {
                    self.key_pools
                        .record_tokens(&provider.id, kid, u.total_tokens());
                }
                for p in plugins {
                    p.on_provider_end(&px, &Ok(())).await;
                }
                Ok((resp, ttfb, px.vision_adapter_used, px.selected_key_id))
            }
            Err(fault) => {
                px.latency_ms = call_start.elapsed().as_millis() as u64;
                px.status_code = Some(fault.status.as_u16());
                if let Some(ref kid) = px.selected_key_id {
                    if fault.triggers_cooldown() {
                        self.key_pools.record_rate_limit_for_model(
                            &provider.id,
                            kid,
                            &target.model,
                            fault.retry_after,
                        );
                    } else if fault.is_provider_misconfigured() {
                        self.key_pools
                            .record_auth_failure_for_model_async(
                                &self.store,
                                &provider.id,
                                kid,
                                &target.model,
                                fault.status.as_u16(),
                                &fault.message,
                            )
                            .await;
                    }
                }
                let err_res = Err(fault.clone());
                for p in plugins {
                    p.on_provider_end(&px, &err_res).await;
                }
                Err(fault)
            }
        }
    }

    pub(super) fn log_hedge_lost(
        &self,
        cx: &ClientContext,
        loser: &RouteTarget,
        loser_key_id: Option<&str>,
    ) {
        let snap = self.store.snapshot();
        let (est_input_toks, est_cost) =
            estimate_hedge_lost_cost_usd(&snap, &loser.provider_id, &loser.model, &cx.request);
        let mut entry = cx.to_log_entry();
        entry.id = format!("{}-hedge-lost-{}", cx.request_id, loser.provider_id);
        entry.provider_id = loser.provider_id.clone();
        entry.provider_key_id = loser_key_id.map(str::to_string);
        entry.model = loser.model.clone();
        entry.outcome = RequestOutcome::HedgeLost;
        entry.status_code = 499;
        if est_input_toks > 0 {
            entry.input_tokens = Some(est_input_toks);
        }
        entry.estimated_cost_usd = est_cost;
        entry.error_code = Some("hedge_lost".into());
        if let Some(ref b) = self.budget {
            b.record_usage(
                entry.key_id.as_deref(),
                loser_key_id,
                est_input_toks,
                est_cost,
            );
        }
        self.store.record_log(entry);
    }
}
