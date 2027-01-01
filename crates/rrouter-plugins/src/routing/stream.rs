use super::{ExecutionPermits, ResolvedRoute, RoutingEngine};
use futures_util::StreamExt;
use rand::Rng;
use rrouter_core::{
    ClientContext, Fault, GatewayResult, Plugin, ProviderContext, RequestOutcome, RouteTarget,
    StreamEvent, Usage,
};
use rrouter_store::GatewayStore;
use rrouter_upstream::EventStream;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::warn;

use crate::budget::{BudgetTracker, DEFAULT_ESTIMATED_OUTPUT_TOKENS};
use crate::key_runtime::{PickOutcome, ProviderKeyPoolManager};
use crate::pricing::{estimate_cost_usd, estimate_request_input_tokens, estimate_text_tokens};

struct StreamPrepDisconnectGuard {
    cx: Option<ClientContext>,
    started: Instant,
    store: Arc<GatewayStore>,
    key_pools: Arc<ProviderKeyPoolManager>,
    budget: Option<Arc<BudgetTracker>>,
    plugins: Arc<Vec<Arc<dyn Plugin>>>,
}

impl StreamPrepDisconnectGuard {
    fn take(&mut self) -> Option<ClientContext> {
        self.cx.take()
    }
}

impl Drop for StreamPrepDisconnectGuard {
    fn drop(&mut self) {
        let Some(mut cx) = self.cx.take() else {
            return;
        };
        if !cx.upstream_dispatched {
            // Drop cx directly so BudgetReservationGuard releases the reservation with 0 charge.
            return;
        }
        cx.latency_ms = self.started.elapsed().as_millis() as u64;
        let est_in = estimate_request_input_tokens(&cx.request).max(1);
        let est_out = cx
            .request
            .options
            .max_output_tokens
            .unwrap_or(DEFAULT_ESTIMATED_OUTPUT_TOKENS);
        let usage = Usage::new(est_in, est_out);
        cx.usage = Some(usage);
        if let (Some(pid), Some(kid)) = (&cx.final_provider_id, &cx.provider_key_id) {
            self.key_pools.record_tokens(pid, kid, usage.total_tokens());
        }
        if let (Some(pid), Some(m)) = (&cx.final_provider_id, &cx.final_model) {
            let snap = self.store.snapshot();
            cx.estimated_cost_usd = estimate_cost_usd(&snap, pid, m, Some(usage));
        }
        if let Some(ref budget) = self.budget {
            budget.reconcile_usage(
                &cx.request_id,
                cx.key_profile.as_ref().map(|p| p.key_id.as_str()),
                cx.provider_key_id.as_deref(),
                usage.total_tokens(),
                cx.estimated_cost_usd,
            );
            cx.budget_reconciled = true;
            cx.drop_guards.clear();
        }
        cx.outcome = RequestOutcome::ClientDisconnect;
        cx.error_code = Some("client_disconnect".to_string());
        let plugins = self.plugins.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                for p in plugins.iter() {
                    p.on_client_end(&cx, &Ok(())).await;
                }
            });
        }
    }
}

impl RoutingEngine {
    pub async fn execute_chat_stream(
        self: &Arc<Self>,
        cx: ClientContext,
        plugins: Arc<Vec<Arc<dyn Plugin>>>,
    ) -> GatewayResult<EventStream> {
        self.execute_chat_stream_with_headers(cx, plugins)
            .await
            .map(|(s, _)| s)
    }

    pub async fn execute_chat_stream_with_headers(
        self: &Arc<Self>,
        mut cx: ClientContext,
        plugins: Arc<Vec<Arc<dyn Plugin>>>,
    ) -> GatewayResult<(EventStream, HashMap<String, String>)> {
        let started = Instant::now();
        let permits = match self.acquire_execution_permits(cx.key_profile.as_ref()) {
            Ok(p) => p,
            Err(fault) => {
                cx.latency_ms = started.elapsed().as_millis() as u64;
                cx.status_code = fault.status.as_u16();
                cx.outcome = RequestOutcome::Error;
                cx.error_code = Some(fault.code.clone());
                for p in plugins.iter() {
                    p.on_client_end(&cx, &Err(fault.clone())).await;
                }
                return Err(fault);
            }
        };
        self.execute_chat_stream_with_permits(cx, plugins, permits)
            .await
    }

    pub async fn execute_chat_stream_with_permits(
        self: &Arc<Self>,
        cx: ClientContext,
        plugins: Arc<Vec<Arc<dyn Plugin>>>,
        permits: ExecutionPermits,
    ) -> GatewayResult<(EventStream, HashMap<String, String>)> {
        let started = Instant::now();
        let (mut tx_ready, rx_ready) = tokio::sync::oneshot::channel::<
            GatewayResult<(EventStream, HashMap<String, String>)>,
        >();
        let engine = self.clone();

        tokio::spawn(async move {
            let mut prep_guard = StreamPrepDisconnectGuard {
                cx: Some(cx),
                started,
                store: engine.store.clone(),
                key_pools: engine.key_pools.clone(),
                budget: engine.budget.clone(),
                plugins: plugins.clone(),
            };

            let mut client_disconnected_before_first_byte = false;
            let prepared = {
                let mut prep_fut = std::pin::pin!(async {
                    let cx = prep_guard
                        .cx
                        .as_mut()
                        .ok_or_else(|| Fault::internal("missing stream context"))?;
                    let session_key = cx.session_id.clone().or_else(|| cx.request.user.clone());
                    let resolved = engine.resolve_route_with_session(
                        &cx.request.model,
                        cx.key_profile.as_ref(),
                        cx.request.has_images(),
                        session_key.as_deref(),
                    )?;
                    cx.resolved_route = Some(resolved.route_name.clone());
                    cx.targets = resolved.targets.clone();

                    let committed = engine
                        .open_committed_stream(cx, &resolved, &plugins)
                        .await?;
                    if let (Some(pid), Some(m)) = (&cx.final_provider_id, &cx.final_model) {
                        let chosen = RouteTarget {
                            provider_id: pid.clone(),
                            model: m.clone(),
                            ..RouteTarget::default()
                        };
                        if let Some(pinned) =
                            engine.record_sticky_binding(&resolved, session_key.as_deref(), &chosen)
                        {
                            cx.response_headers
                                .insert("x-rrouter-sticky-target".to_string(), pinned);
                        }
                    }
                    Ok::<_, Fault>(committed)
                });

                tokio::select! {
                    res = &mut prep_fut => res,
                    _ = tx_ready.closed() => {
                        client_disconnected_before_first_byte = true;
                        match tokio::time::timeout(Duration::from_secs(60), prep_fut).await {
                            Ok(res) => res,
                            Err(_) => Err(Fault::provider_timeout("upstream stream timed out after client disconnect")),
                        }
                    }
                }
            };

            let Some(mut cx) = prep_guard.take() else {
                let _ = tx_ready.send(Err(Fault::internal("missing stream context")));
                return;
            };

            if client_disconnected_before_first_byte {
                finalize_detached_stream_prep_disconnect(
                    &engine.store,
                    &engine,
                    &plugins,
                    &mut cx,
                    started,
                    prepared,
                    permits,
                )
                .await;
                return;
            }

            let committed = match prepared {
                Ok(v) => v,
                Err(fault) => {
                    cx.latency_ms = started.elapsed().as_millis() as u64;
                    cx.status_code = fault.status.as_u16();
                    cx.outcome = RequestOutcome::Error;
                    cx.error_code = Some(fault.code.clone());
                    for p in plugins.iter() {
                        p.on_client_end(&cx, &Err(fault.clone())).await;
                    }
                    let _ = tx_ready.send(Err(fault));
                    return;
                }
            };

            let out_headers = cx.response_headers.clone();
            let (tx, rx) = mpsc::channel::<GatewayResult<StreamEvent>>(64);
            let ev_stream: EventStream = Box::pin(ReceiverStream::new(rx));
            if tx_ready.send(Ok((ev_stream, out_headers))).is_err() {
                finalize_detached_stream_prep_disconnect(
                    &engine.store,
                    &engine,
                    &plugins,
                    &mut cx,
                    started,
                    Ok(committed),
                    permits,
                )
                .await;
                return;
            }

            let store = engine.store.clone();
            let start_time = started;
            let _permits = permits;
            let mut stream = committed.stream;
            let mut final_usage: Option<Usage> = None;
            let mut midstream_err: Option<Fault> = None;
            let mut client_disconnected = false;
            let mut emitted_output_chars: usize = 0;

            let mut finished = false;

            for ev in committed.initial_events {
                emitted_output_chars =
                    emitted_output_chars.saturating_add(stream_event_output_chars(&ev));
                finished |= matches!(ev, StreamEvent::Finish { .. });
                if let StreamEvent::Usage { usage } = &ev {
                    if let Some(u) = &mut final_usage {
                        u.merge_max(usage);
                    } else {
                        final_usage = Some(*usage);
                    }
                }
                if tx.send(Ok(ev)).await.is_err() {
                    drop(stream);
                    finalize_stream_log(
                        &store,
                        &engine,
                        &plugins,
                        &mut cx,
                        start_time,
                        final_usage,
                        None,
                        !finished,
                        emitted_output_chars,
                    )
                    .await;
                    return;
                }
            }

            loop {
                tokio::select! {
                    biased;
                    _ = tx.closed() => {
                        if !finished {
                            client_disconnected = true;
                        }
                        drop(stream);
                        break;
                    }
                    item = stream.next() => {
                        match item {
                            Some(Ok(ev)) => {
                                emitted_output_chars = emitted_output_chars
                                    .saturating_add(stream_event_output_chars(&ev));
                                if let StreamEvent::Usage { usage } = &ev {
                                    if let Some(u) = &mut final_usage {
                                        u.merge_max(usage);
                                    } else {
                                        final_usage = Some(*usage);
                                    }
                                }
                                finished |= matches!(ev, StreamEvent::Finish { .. });
                                if let StreamEvent::Error { ref message, .. } = ev {
                                    let mid = Fault::provider_network(message.clone()).with_midstream();
                                    engine.record_failure(
                                        cx.final_provider_id.as_deref().unwrap_or(""),
                                        &mid,
                                    );
                                    midstream_err = Some(mid);
                                    let _ = tx.send(Ok(ev)).await;
                                    break;
                                }
                                if tx.send(Ok(ev)).await.is_err() {
                                    if !finished {
                                        client_disconnected = true;
                                    }
                                    drop(stream);
                                    break;
                                }
                            }
                            Some(Err(fault)) => {
                                let mid = fault.with_midstream();
                                engine.record_failure(
                                    cx.final_provider_id.as_deref().unwrap_or(""),
                                    &mid,
                                );
                                let _ = tx
                                    .send(Ok(StreamEvent::Error {
                                        code: mid.code.clone(),
                                        message: mid.message.clone(),
                                    }))
                                    .await;
                                midstream_err = Some(mid);
                                break;
                            }
                            None => {
                                if !finished {
                                    let mid = Fault::provider_network(
                                        "upstream stream ended before completion",
                                    )
                                    .with_midstream();
                                    engine.record_failure(
                                        cx.final_provider_id.as_deref().unwrap_or(""),
                                        &mid,
                                    );
                                    let _ = tx
                                        .send(Ok(StreamEvent::Error {
                                            code: mid.code.clone(),
                                            message: mid.message.clone(),
                                        }))
                                        .await;
                                    midstream_err = Some(mid);
                                }
                                break;
                            }
                        }
                    }
                }
            }

            finalize_stream_log(
                &store,
                &engine,
                &plugins,
                &mut cx,
                start_time,
                final_usage,
                midstream_err,
                client_disconnected,
                emitted_output_chars,
            )
            .await;
        });

        rx_ready
            .await
            .unwrap_or_else(|_| Err(Fault::internal("stream preparation task terminated")))
    }

    async fn open_committed_stream(
        &self,
        cx: &mut ClientContext,
        resolved: &ResolvedRoute,
        plugins: &[Arc<dyn Plugin>],
    ) -> GatewayResult<CommittedStream> {
        let mut start_idx = 0usize;
        let mut last_err: Option<Fault> = None;

        if let Some(delay_ms) = resolved.hedge_delay_ms {
            if resolved.targets.len() >= 2 {
                let t0 = resolved.targets[0].clone();
                let t1 = resolved.targets[1].clone();
                let req_id = cx.request_id.clone();
                let req_clone = cx.request.clone();
                let key_id = cx.key_profile.as_ref().map(|p| p.key_id.clone());
                let key_name = cx.key_profile.as_ref().map(|p| p.name.clone());
                let sess_id = cx.session_id.clone();
                let picked_k0 = Arc::new(parking_lot::Mutex::new(None::<String>));
                let picked_k1 = Arc::new(parking_lot::Mutex::new(None::<String>));

                cx.attempts += 1;
                cx.upstream_dispatched = true;
                cx.final_provider_id = Some(t0.provider_id.clone());
                cx.final_model = Some(t0.model.clone());
                let f0 = self.open_and_peek_stream(
                    &req_id,
                    Some(&resolved.route_name),
                    key_id.as_deref(),
                    key_name.as_deref(),
                    sess_id.as_deref(),
                    &req_clone,
                    &t0,
                    plugins,
                    Some(picked_k0.clone()),
                );
                tokio::pin!(f0);

                let early = tokio::select! {
                    r = &mut f0 => Some(r),
                    _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => None,
                };
                match early {
                    Some(Ok(c)) => {
                        self.apply_committed_meta(cx, &t0, &c, false);
                        return Ok(c);
                    }
                    Some(Err(e0)) => {
                        self.record_failure(&t0.provider_id, &e0);
                        if !e0.allows_fallback() {
                            return Err(e0);
                        }
                        start_idx = 1;
                        last_err = Some(e0);
                    }
                    None => {
                        cx.attempts += 1;
                        let f1 = self.open_and_peek_stream(
                            &req_id,
                            Some(&resolved.route_name),
                            key_id.as_deref(),
                            key_name.as_deref(),
                            sess_id.as_deref(),
                            &req_clone,
                            &t1,
                            plugins,
                            Some(picked_k1.clone()),
                        );
                        tokio::pin!(f1);
                        let (winner, res) = tokio::select! {
                            r0 = &mut f0 => match r0 {
                                Ok(c) => (0, Ok(c)),
                                Err(e) => {
                                    self.record_failure(&t0.provider_id, &e);
                                    (1, f1.await)
                                }
                            },
                            r1 = &mut f1 => match r1 {
                                Ok(c) => (1, Ok(c)),
                                Err(e) => {
                                    self.record_failure(&t1.provider_id, &e);
                                    (0, f0.await)
                                }
                            },
                        };
                        match res {
                            Ok(c) => {
                                let (won, lost, lost_kid) = if winner == 0 {
                                    (&t0, &t1, picked_k1.lock().clone())
                                } else {
                                    (&t1, &t0, picked_k0.lock().clone())
                                };
                                self.log_hedge_lost(cx, lost, lost_kid.as_deref());
                                self.apply_committed_meta(cx, won, &c, winner == 1);
                                return Ok(c);
                            }
                            Err(e_other) => {
                                let other_target = if winner == 0 { &t0 } else { &t1 };
                                self.record_failure(&other_target.provider_id, &e_other);
                                if !e_other.allows_fallback() {
                                    return Err(e_other);
                                }
                                start_idx = 2;
                                last_err = Some(e_other);
                            }
                        }
                    }
                }
            }
        }

        let max_targets = resolved.tries.min(resolved.targets.len());

        for (offset, target) in resolved
            .targets
            .iter()
            .take(max_targets)
            .skip(start_idx)
            .enumerate()
        {
            let idx = start_idx + offset;
            let max_key_switches = self
                .store
                .snapshot()
                .provider_keys
                .get(&target.provider_id)
                .map(|v| v.len().clamp(1, 32))
                .unwrap_or(1);
            let total_tries = 1 + resolved.retry_count;
            let mut tried_keys = HashSet::new();

            for _key_round in 0..max_key_switches {
                let snap = self.store.snapshot();
                let Some(provider_cfg) = snap.providers.get(&target.provider_id).cloned() else {
                    break;
                };
                let (sel_kid, sel_ref) = match self.key_pools.pick_key_for_model(
                    &snap,
                    &provider_cfg,
                    &target.model,
                    &tried_keys,
                ) {
                    PickOutcome::Keyless => (
                        None,
                        (!provider_cfg.secret_ref.trim().is_empty())
                            .then(|| provider_cfg.secret_ref.clone()),
                    ),
                    PickOutcome::Picked(pk) => {
                        tried_keys.insert(pk.key_id.clone());
                        (Some(pk.key_id), Some(pk.secret_ref))
                    }
                    PickOutcome::Exhausted => {
                        if last_err.is_none() {
                            last_err = Some(Fault::provider_status(
                                http::StatusCode::TOO_MANY_REQUESTS,
                                format!(
                                    "all API keys for provider `{}` are unavailable",
                                    provider_cfg.id
                                ),
                            ));
                        }
                        break;
                    }
                };

                let mut switch_to_next_key = false;
                for retry_i in 0..total_tries {
                    cx.attempts += 1;
                    cx.upstream_dispatched = true;
                    cx.final_provider_id = Some(target.provider_id.clone());
                    cx.final_model = Some(target.model.clone());
                    cx.provider_key_id = sel_kid.clone();
                    match self
                        .open_and_peek_stream_with_key(
                            &cx.request_id,
                            Some(&resolved.route_name),
                            cx.key_profile.as_ref().map(|p| p.key_id.as_str()),
                            cx.key_profile.as_ref().map(|p| p.name.as_str()),
                            cx.session_id.as_deref(),
                            &cx.request,
                            target,
                            sel_kid.clone(),
                            sel_ref.clone(),
                            plugins,
                        )
                        .await
                    {
                        Ok(committed) => {
                            self.apply_committed_meta(cx, target, &committed, idx > 0);
                            return Ok(committed);
                        }
                        Err(fault) => {
                            last_err = Some(fault.clone());
                            if let Some(ref kid) = sel_kid {
                                if fault.triggers_cooldown() {
                                    self.key_pools.record_rate_limit_for_model(
                                        &target.provider_id,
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
                                            &target.provider_id,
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
                                self.record_failure(&target.provider_id, &fault);
                            }
                            if !fault.allows_fallback() {
                                return Err(fault);
                            }
                            if retry_i + 1 < total_tries && fault.is_retryable() {
                                let base = resolved.retry_backoff_ms.max(50);
                                let jitter = rand::thread_rng().gen_range(0..=(base / 2).max(1));
                                let sleep_ms = base.saturating_mul(1u64 << retry_i.min(4)) + jitter;
                                tokio::time::sleep(Duration::from_millis(sleep_ms.min(10_000)))
                                    .await;
                                continue;
                            }
                            break;
                        }
                    }
                }
                if !switch_to_next_key {
                    break;
                }
            }
        }

        Err(last_err.unwrap_or_else(|| Fault::internal("all streaming targets failed")))
    }

    pub(super) fn attach_dropped_params_header(&self, cx: &mut ClientContext, provider_id: &str) {
        let snap = self.store.snapshot();
        if let Some(provider) = snap.providers.get(provider_id) {
            if provider.format == rrouter_core::ApiFormat::Anthropic
                && cx.request.options.max_output_tokens.is_none()
            {
                let defaulted = self.effective_anthropic_default_max_tokens(provider);
                cx.response_headers.insert(
                    "x-rrouter-defaulted-max-tokens".to_string(),
                    defaulted.to_string(),
                );
            }
            let dropped = rrouter_formats::collect_dropped_params(provider.format, &cx.request);
            if !dropped.is_empty() {
                let joined = dropped.join(",");
                warn!(
                    request_id = %cx.request_id,
                    provider_id = %provider_id,
                    target_format = %provider.format,
                    dropped_params = %joined,
                    "request parameters omitted during cross-format translation"
                );
                cx.response_headers
                    .insert("x-rrouter-dropped-params".to_string(), joined);
            }
        }
    }

    fn apply_committed_meta(
        &self,
        cx: &mut ClientContext,
        target: &RouteTarget,
        committed: &CommittedStream,
        is_fallback: bool,
    ) {
        self.record_success(&target.provider_id, committed.ttfb_ms);
        cx.final_provider_id = Some(target.provider_id.clone());
        self.attach_dropped_params_header(cx, &target.provider_id);
        cx.provider_key_id = committed.selected_key_id.clone();
        cx.final_model = Some(target.model.clone());
        cx.ttfb_ms = Some(committed.ttfb_ms);
        cx.vision_adapter_used = committed.vision_adapter_used;
        cx.status_code = 200;
        cx.outcome = if is_fallback {
            RequestOutcome::FallbackOk
        } else {
            RequestOutcome::Ok
        };
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_and_peek_stream(
        &self,
        request_id: &str,
        route_name: Option<&str>,
        client_key_id: Option<&str>,
        client_key_name: Option<&str>,
        session_id: Option<&str>,
        base_req: &rrouter_core::ChatRequest,
        target: &RouteTarget,
        plugins: &[Arc<dyn Plugin>],
        picked_key_out: Option<Arc<parking_lot::Mutex<Option<String>>>>,
    ) -> GatewayResult<CommittedStream> {
        let snap = self.store.snapshot();
        let provider = snap
            .providers
            .get(&target.provider_id)
            .cloned()
            .ok_or_else(|| {
                Fault::not_found(format!("provider `{}` not found", target.provider_id))
            })?;
        let (sel_kid, sel_ref) = match self.key_pools.pick_key_for_model(
            &snap,
            &provider,
            &target.model,
            &HashSet::new(),
        ) {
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
            *out.lock() = sel_kid.clone();
        }
        let res = self
            .open_and_peek_stream_with_key(
                request_id,
                route_name,
                client_key_id,
                client_key_name,
                session_id,
                base_req,
                target,
                sel_kid.clone(),
                sel_ref,
                plugins,
            )
            .await;
        if let (Err(ref fault), Some(ref kid)) = (&res, &sel_kid) {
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
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn open_and_peek_stream_with_key(
        &self,
        request_id: &str,
        route_name: Option<&str>,
        client_key_id: Option<&str>,
        client_key_name: Option<&str>,
        session_id: Option<&str>,
        base_req: &rrouter_core::ChatRequest,
        target: &RouteTarget,
        selected_key_id: Option<String>,
        selected_secret_ref: Option<String>,
        plugins: &[Arc<dyn Plugin>],
    ) -> GatewayResult<CommittedStream> {
        let snap = self.store.snapshot();
        let provider = snap
            .providers
            .get(&target.provider_id)
            .cloned()
            .ok_or_else(|| {
                Fault::not_found(format!("provider `{}` not found", target.provider_id))
            })?;

        let mut req = base_req.clone();
        req.model = target.model.clone();
        if provider.format == rrouter_core::ApiFormat::Anthropic
            && req.options.max_output_tokens.is_none()
        {
            req.options.max_output_tokens =
                Some(self.effective_anthropic_default_max_tokens(&provider));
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
            selected_key_id: selected_key_id.clone(),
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

        let start = Instant::now();
        let open_res: GatewayResult<CommittedStream> = async {
            let (mut stream, _) = self
                .upstream
                .send_chat_stream(&px.provider, &px.request, &px.headers)
                .await?;

            const MAX_PEEK_EVENTS: usize = 64;
            let peek_timeout =
                Duration::from_secs(provider.timeouts.first_chunk_timeout_secs.max(1));
            let mut initial_events = Vec::new();
            let peek_res = tokio::time::timeout(peek_timeout, async {
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(StreamEvent::Error { message, .. }) => {
                            return Err(Fault::provider_network(message));
                        }
                        Ok(ev) => {
                            let commit =
                                ev.is_content_event() || matches!(ev, StreamEvent::Finish { .. });
                            initial_events.push(ev);
                            if commit {
                                return Ok(());
                            }
                            if initial_events.len() >= MAX_PEEK_EVENTS {
                                return Err(Fault::provider_network(
                                    "upstream stream exceeded maximum pre-content peek events",
                                ));
                            }
                        }
                        Err(fault) => {
                            return Err(fault);
                        }
                    }
                }
                Ok(())
            })
            .await;
            match peek_res {
                Ok(Ok(())) => {}
                Ok(Err(fault)) => return Err(fault),
                Err(_) => {
                    return Err(Fault::provider_timeout(
                        "upstream stream timed out waiting for first content event",
                    ));
                }
            }

            if !initial_events
                .iter()
                .any(|e| e.is_content_event() || matches!(e, StreamEvent::Finish { .. }))
            {
                return Err(Fault::provider_network(
                    "upstream stream ended before any content",
                ));
            }

            let ttfb = start.elapsed().as_millis() as u64;
            Ok(CommittedStream {
                initial_events,
                stream,
                ttfb_ms: ttfb,
                vision_adapter_used: px.vision_adapter_used,
                selected_key_id: px.selected_key_id.clone(),
            })
        }
        .await;

        px.latency_ms = start.elapsed().as_millis() as u64;
        let end_res = match &open_res {
            Ok(c) => {
                px.ttfb_ms = Some(c.ttfb_ms);
                px.status_code = Some(200);
                Ok(())
            }
            Err(fault) => {
                px.status_code = Some(fault.status.as_u16());
                Err(fault.clone())
            }
        };
        for p in plugins {
            p.on_provider_end(&px, &end_res).await;
        }
        open_res
    }
}

struct CommittedStream {
    initial_events: Vec<StreamEvent>,
    stream: EventStream,
    ttfb_ms: u64,
    vision_adapter_used: bool,
    selected_key_id: Option<String>,
}

fn stream_event_output_chars(ev: &StreamEvent) -> usize {
    match ev {
        StreamEvent::TextDelta { text }
        | StreamEvent::RefusalDelta { text }
        | StreamEvent::ReasoningDelta { text } => text.len(),
        StreamEvent::ToolCallStart { name, .. } => name.len(),
        StreamEvent::ToolCallDelta {
            arguments_delta, ..
        } => arguments_delta.len(),
        _ => 0,
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_stream_log(
    store: &GatewayStore,
    engine: &RoutingEngine,
    plugins: &[Arc<dyn Plugin>],
    cx: &mut ClientContext,
    start: Instant,
    mut usage: Option<Usage>,
    midstream_err: Option<Fault>,
    client_disconnected: bool,
    emitted_output_chars: usize,
) {
    cx.latency_ms = start.elapsed().as_millis() as u64;
    if (client_disconnected && midstream_err.is_none())
        || (emitted_output_chars > 0 && usage.is_none_or(|u| u.output_tokens == 0))
    {
        let mut u = usage.unwrap_or_default();
        if u.input_tokens == 0 {
            u.input_tokens = estimate_request_input_tokens(&cx.request).max(1);
        }
        if u.output_tokens == 0 && emitted_output_chars > 0 {
            u.output_tokens = estimate_text_tokens(emitted_output_chars);
        }
        usage = Some(u);
    }
    cx.usage = usage;
    if let (Some(pid), Some(kid), Some(u)) = (&cx.final_provider_id, &cx.provider_key_id, usage) {
        engine.key_pools().record_tokens(pid, kid, u.total_tokens());
    }
    if let (Some(pid), Some(m)) = (&cx.final_provider_id, &cx.final_model) {
        let snap = store.snapshot();
        cx.estimated_cost_usd = estimate_cost_usd(&snap, pid, m, usage);
    }
    let end_res = if let Some(err) = midstream_err {
        cx.outcome = RequestOutcome::ErrorMidstream;
        cx.error_code = Some(err.code.clone());
        Err(err)
    } else if client_disconnected {
        cx.outcome = RequestOutcome::ClientDisconnect;
        cx.error_code = Some("client_disconnect".to_string());
        Ok(())
    } else {
        Ok(())
    };
    for p in plugins {
        p.on_client_end(cx, &end_res).await;
    }
}

async fn finalize_detached_stream_prep_disconnect(
    store: &GatewayStore,
    engine: &RoutingEngine,
    plugins: &[Arc<dyn Plugin>],
    cx: &mut ClientContext,
    start: Instant,
    prepared: GatewayResult<CommittedStream>,
    _permits: ExecutionPermits,
) {
    let mut final_usage: Option<Usage> = None;
    let mut emitted_output_chars: usize = 0;

    if let Ok(mut committed) = prepared {
        for ev in committed.initial_events {
            emitted_output_chars =
                emitted_output_chars.saturating_add(stream_event_output_chars(&ev));
            if let StreamEvent::Usage { usage } = &ev {
                if let Some(u) = &mut final_usage {
                    u.merge_max(usage);
                } else {
                    final_usage = Some(*usage);
                }
            }
        }
        let drain_deadline = Duration::from_secs(30);
        let _ = tokio::time::timeout(drain_deadline, async {
            while let Some(item) = committed.stream.next().await {
                match item {
                    Ok(ev) => {
                        emitted_output_chars =
                            emitted_output_chars.saturating_add(stream_event_output_chars(&ev));
                        if let StreamEvent::Usage { usage } = &ev {
                            if let Some(u) = &mut final_usage {
                                u.merge_max(usage);
                            } else {
                                final_usage = Some(*usage);
                            }
                        }
                        if matches!(ev, StreamEvent::Finish { .. } | StreamEvent::Error { .. }) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        })
        .await;
    } else if !cx.upstream_dispatched {
        cx.latency_ms = start.elapsed().as_millis() as u64;
        cx.outcome = RequestOutcome::ClientDisconnect;
        cx.error_code = Some("client_disconnect".to_string());
        let err = prepared
            .err()
            .unwrap_or_else(|| Fault::internal("disconnected before upstream dispatch"));
        for p in plugins {
            p.on_client_end(cx, &Err(err.clone())).await;
        }
        return;
    }

    if final_usage.is_none() {
        let est_in = estimate_request_input_tokens(&cx.request).max(1);
        let est_out = if emitted_output_chars > 0 {
            estimate_text_tokens(emitted_output_chars).max(1)
        } else {
            cx.request
                .options
                .max_output_tokens
                .unwrap_or(DEFAULT_ESTIMATED_OUTPUT_TOKENS)
        };
        final_usage = Some(Usage::new(est_in, est_out));
    }

    finalize_stream_log(
        store,
        engine,
        plugins,
        cx,
        start,
        final_usage,
        None,
        true,
        emitted_output_chars,
    )
    .await;
}
