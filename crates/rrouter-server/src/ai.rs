use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use futures_util::StreamExt;
use rrouter_core::{
    ApiFormat, AssembledResponse, ClientContext, Fault, PluginAction, RequestOutcome, StreamEvent,
    Usage,
};
use rrouter_formats::{decode_chat_request, make_stream_encoder, try_encode_chat_response};
use rrouter_plugins::{
    estimate_cost_usd, estimate_request_input_tokens, DEFAULT_ESTIMATED_OUTPUT_TOKENS,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

use crate::auth::{authenticate_client, extract_session_id};
use crate::AppState;

#[derive(Debug, Default, Deserialize)]
pub struct ClientQuery {
    pub key: Option<String>,
    pub alt: Option<String>,
}

pub fn fault_response(format: ApiFormat, fault: &Fault) -> Response {
    let payload = match format {
        ApiFormat::Anthropic => json!({
            "type": "error",
            "error": {
                "type": fault.code,
                "message": fault.message,
            }
        }),
        ApiFormat::Gemini => json!({
            "error": {
                "code": fault.status.as_u16(),
                "message": fault.message,
                "status": fault.code.to_uppercase(),
            }
        }),
        ApiFormat::OpenAiChat | ApiFormat::OpenAiResponses => json!({
            "error": {
                "message": fault.message,
                "type": fault.kind.as_str(),
                "code": fault.code,
            }
        }),
    };
    let mut resp = (fault.status, Json(payload)).into_response();
    if let Some(ra) = fault.retry_after {
        if let Ok(val) = header::HeaderValue::from_str(&ra.as_secs().max(1).to_string()) {
            resp.headers_mut().insert(header::RETRY_AFTER, val);
        }
    }
    resp
}

pub(crate) fn attach_extra_headers(
    resp: &mut Response,
    extra: &std::collections::HashMap<String, String>,
) {
    for (k, v) in extra {
        if let (Ok(name), Ok(val)) = (
            header::HeaderName::from_bytes(k.as_bytes()),
            header::HeaderValue::from_str(v),
        ) {
            resp.headers_mut().insert(name, val);
        }
    }
}

pub async fn openai_chat_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    handle_chat(
        state,
        ApiFormat::OpenAiChat,
        "/v1/chat/completions",
        headers,
        query.key.as_deref(),
        body,
        None,
        false,
    )
    .await
}

pub async fn anthropic_messages_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    handle_chat(
        state,
        ApiFormat::Anthropic,
        "/v1/messages",
        headers,
        query.key.as_deref(),
        body,
        None,
        false,
    )
    .await
}

pub async fn openai_responses_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    handle_chat(
        state,
        ApiFormat::OpenAiResponses,
        "/v1/responses",
        headers,
        query.key.as_deref(),
        body,
        None,
        false,
    )
    .await
}

pub async fn gemini_generate_handler(
    State(state): State<Arc<AppState>>,
    Path(model_action): Path<String>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    let (model, action) = match model_action.rsplit_once(':') {
        Some((m, a)) => (m, a),
        None => {
            return fault_response(
                ApiFormat::Gemini,
                &Fault::bad_request(
                    "expected /v1beta/models/{model}:generateContent or :streamGenerateContent",
                ),
            );
        }
    };
    let is_stream = match action {
        "generateContent" => false,
        "streamGenerateContent" => true,
        _ => {
            return fault_response(
                ApiFormat::Gemini,
                &Fault::bad_request(
                    "unsupported Gemini action: only :generateContent and :streamGenerateContent are allowed",
                ),
            );
        }
    };
    let endpoint = format!("/v1beta/models/{model}:{action}");
    handle_chat(
        state,
        ApiFormat::Gemini,
        &endpoint,
        headers,
        query.key.as_deref(),
        body,
        Some(model),
        is_stream,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn handle_chat(
    state: Arc<AppState>,
    client_format: ApiFormat,
    endpoint: &str,
    headers: HeaderMap,
    query_key: Option<&str>,
    body: Bytes,
    gemini_model: Option<&str>,
    gemini_stream: bool,
) -> Response {
    let start = Instant::now();
    if body.len() > state.boot.max_json_body_bytes {
        return fault_response(
            client_format,
            &Fault::bad_request("request body exceeds configured size limit"),
        );
    }

    let key_profile = match authenticate_client(&state.boot, &state.store, &headers, query_key) {
        Ok(p) => p,
        Err(e) => return fault_response(client_format, &e),
    };
    let session_id = extract_session_id(&headers);

    let req = match decode_chat_request(client_format, &body, gemini_model, gemini_stream) {
        Ok(r) => r,
        Err(e) => return fault_response(client_format, &e),
    };

    let mut cx = ClientContext::new(client_format, endpoint, req, key_profile, session_id);
    if headers
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|cc| cc.contains("no-cache") || cc.contains("no-store"))
    {
        cx.metadata.insert("no_cache".to_string(), "1".to_string());
    }
    if let Some(tp) = headers
        .get("traceparent")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cx.metadata
            .insert("traceparent".to_string(), tp.to_string());
    }

    let permits = match state
        .routing
        .acquire_execution_permits(cx.key_profile.as_ref())
    {
        Ok(p) => p,
        Err(fault) => {
            cx.latency_ms = start.elapsed().as_millis() as u64;
            cx.status_code = fault.status.as_u16();
            cx.outcome = RequestOutcome::Error;
            cx.error_code = Some(fault.code.clone());
            let resp = fault_response(client_format, &fault);
            let plugins = state.plugins.clone();
            tokio::spawn(async move {
                for p in plugins.iter() {
                    p.on_client_end(&cx, &Err(fault.clone())).await;
                }
            });
            return resp;
        }
    };

    struct ChatDisconnectGuard {
        cx: Option<ClientContext>,
        started: Instant,
        state: Arc<AppState>,
    }

    impl ChatDisconnectGuard {
        fn take(&mut self) -> Option<ClientContext> {
            self.cx.take()
        }
    }

    impl Drop for ChatDisconnectGuard {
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
                self.state
                    .routing
                    .key_pools()
                    .record_tokens(pid, kid, usage.total_tokens());
            }
            if let (Some(pid), Some(m)) = (&cx.final_provider_id, &cx.final_model) {
                let snap = self.state.store.snapshot();
                cx.estimated_cost_usd = estimate_cost_usd(&snap, pid, m, Some(usage));
            }
            self.state.budget.reconcile_usage(
                &cx.request_id,
                cx.key_profile.as_ref().map(|p| p.key_id.as_str()),
                cx.provider_key_id.as_deref(),
                usage.total_tokens(),
                cx.estimated_cost_usd,
            );
            cx.budget_reconciled = true;
            cx.drop_guards.clear();
            cx.outcome = RequestOutcome::ClientDisconnect;
            cx.error_code = Some("client_disconnect".to_string());
            let plugins = self.state.plugins.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    for p in plugins.iter() {
                        p.on_client_end(&cx, &Ok(())).await;
                    }
                });
            }
        }
    }

    let mut req_guard = ChatDisconnectGuard {
        cx: Some(cx),
        started: start,
        state: state.clone(),
    };

    for plugin in state.plugins.iter() {
        let step_res = match req_guard.cx.as_mut() {
            Some(cx) => plugin.on_client(cx).await,
            None => Err(Fault::internal("missing request context")),
        };
        match step_res {
            Ok(PluginAction::Continue) => {}
            Ok(PluginAction::Respond(mut assembled)) => {
                let Some(mut cx) = req_guard.take() else {
                    return fault_response(
                        client_format,
                        &Fault::internal("missing request context"),
                    );
                };
                if assembled.id.is_empty() {
                    assembled.id = format!("resp_{}", uuid::Uuid::new_v4().simple());
                }
                if client_format == ApiFormat::OpenAiResponses {
                    if let Some(ref rs) = state.responses_state {
                        rs.save_turn(
                            cx.key_profile.as_ref().map(|p| p.key_id.as_str()),
                            &assembled.id,
                            &assembled.model,
                            &cx.request.messages,
                            &assembled,
                            cx.request.store,
                        );
                    }
                }
                cx.latency_ms = start.elapsed().as_millis() as u64;
                cx.status_code = 200;
                cx.outcome = RequestOutcome::Ok;
                cx.usage = assembled.usage;
                let is_stream = cx.request.stream;
                let extra_headers = cx.response_headers.clone();
                let plugins = state.plugins.clone();
                tokio::spawn(async move {
                    for p in plugins.iter() {
                        p.on_client_end(&cx, &Ok(())).await;
                    }
                });
                let mut resp = if is_stream {
                    let mut encoder = make_stream_encoder(client_format);
                    let mut buf = Vec::new();
                    for ev in assembled.to_events() {
                        for frame in encoder.encode_event(&ev) {
                            buf.extend_from_slice(frame.as_bytes());
                        }
                    }
                    for tail in encoder.finish() {
                        buf.extend_from_slice(tail.as_bytes());
                    }
                    let mut r = Response::new(Body::from(Bytes::from(buf)));
                    *r.status_mut() = StatusCode::OK;
                    r.headers_mut().insert(
                        header::CONTENT_TYPE,
                        header::HeaderValue::from_static("text/event-stream; charset=utf-8"),
                    );
                    r
                } else {
                    let resp_json = match try_encode_chat_response(client_format, &assembled) {
                        Ok(v) => v,
                        Err(fault) => return fault_response(client_format, &fault),
                    };
                    (StatusCode::OK, Json(resp_json)).into_response()
                };
                attach_extra_headers(&mut resp, &extra_headers);
                return resp;
            }
            Err(fault) => {
                let Some(mut cx) = req_guard.take() else {
                    return fault_response(client_format, &fault);
                };
                cx.latency_ms = start.elapsed().as_millis() as u64;
                cx.status_code = fault.status.as_u16();
                cx.outcome = RequestOutcome::Error;
                cx.error_code = Some(fault.code.clone());
                let mut resp = fault_response(client_format, &fault);
                attach_extra_headers(&mut resp, &cx.response_headers);
                let plugins = state.plugins.clone();
                tokio::spawn(async move {
                    for p in plugins.iter() {
                        p.on_client_end(&cx, &Err(fault.clone())).await;
                    }
                });
                return resp;
            }
        }
    }

    let is_stream = req_guard.cx.as_ref().is_some_and(|c| c.request.stream);
    if is_stream {
        let Some(mut cx) = req_guard.take() else {
            return fault_response(client_format, &Fault::internal("missing request context"));
        };
        let save = match state.responses_state {
            Some(ref rs) if client_format == ApiFormat::OpenAiResponses => Some((
                rs.clone(),
                cx.key_profile.as_ref().map(|p| p.key_id.clone()),
                cx.request.messages.clone(),
                cx.request.store,
            )),
            _ => None,
        };
        let mut output_filters = std::mem::take(&mut cx.output_filters);
        let pre_headers = cx.response_headers.clone();
        let stream_res = state
            .routing
            .execute_chat_stream_with_permits(cx, state.plugins.clone(), permits)
            .await;

        match stream_res {
            Ok((mut ev_stream, post_headers)) => {
                let mut extra_headers = pre_headers;
                extra_headers.extend(post_headers);
                let mut encoder = make_stream_encoder(client_format);
                let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(64);
                tokio::spawn(async move {
                    let mut seen: Vec<StreamEvent> = Vec::new();
                    let mut response_id = String::new();
                    let mut model = String::new();
                    let mut complete = false;
                    let mut saw_error = false;
                    loop {
                        tokio::select! {
                            biased;
                            _ = tx.closed() => {

                                drop(ev_stream);
                                return;
                            }
                            item = ev_stream.next() => {
                                match item {
                                    Some(Ok(ev)) => {

                                        let mut batch = vec![ev];
                                        for filter in output_filters.iter_mut().rev() {
                                            let mut next_batch = Vec::new();
                                            for e in batch {
                                                if let Err(f) = filter.filter_event(e, &mut next_batch) {
                                                    next_batch.push(StreamEvent::Error {
                                                        code: f.code,
                                                        message: f.message,
                                                    });
                                                }
                                            }
                                            batch = next_batch;
                                        }
                                        for mut filtered in batch {
                                            if matches!(filtered, StreamEvent::Error { .. }) {
                                                saw_error = true;
                                            }
                                            if save.is_some() {
                                                if let StreamEvent::Start { id, model: m } = &mut filtered {
                                                    if id.is_empty() {
                                                        *id = format!("resp_{}", uuid::Uuid::new_v4().simple());
                                                    }
                                                    response_id = id.clone();
                                                    model = m.clone();
                                                }
                                                complete |= matches!(filtered, StreamEvent::Finish { .. });
                                                seen.push(filtered.clone());
                                            }
                                            for frame in encoder.encode_event(&filtered) {
                                                if tx.send(Ok(Bytes::from(frame))).await.is_err() {
                                                    drop(ev_stream);
                                                    return;
                                                }
                                            }
                                        }
                                        if saw_error {
                                            break;
                                        }
                                    }
                                    Some(Err(fault)) => {
                                        saw_error = true;
                                        let err_ev = StreamEvent::Error {
                                            code: fault.code,
                                            message: fault.message,
                                        };
                                        for frame in encoder.encode_event(&err_ev) {
                                            let _ = tx.send(Ok(Bytes::from(frame))).await;
                                        }
                                        break;
                                    }
                                    None => break,
                                }
                            }
                        }
                    }

                    if !saw_error {
                        if let Some((rs, owner, prior, store_opt)) = save {
                            if complete && !response_id.is_empty() {
                                let assembled = AssembledResponse::from_events(&seen);
                                rs.save_turn(
                                    owner.as_deref(),
                                    &response_id,
                                    &model,
                                    &prior,
                                    &assembled,
                                    store_opt,
                                );
                            }
                        }
                        for tail in encoder.finish() {
                            if tx.send(Ok(Bytes::from(tail))).await.is_err() {
                                return;
                            }
                        }
                    }
                });

                let byte_stream = tokio_stream::wrappers::ReceiverStream::new(rx);
                let mut resp = Response::new(Body::from_stream(byte_stream));
                *resp.status_mut() = StatusCode::OK;
                resp.headers_mut().insert(
                    header::CONTENT_TYPE,
                    header::HeaderValue::from_static("text/event-stream; charset=utf-8"),
                );
                resp.headers_mut().insert(
                    header::CACHE_CONTROL,
                    header::HeaderValue::from_static("no-cache, no-transform"),
                );
                resp.headers_mut().insert(
                    header::HeaderName::from_static("x-accel-buffering"),
                    header::HeaderValue::from_static("no"),
                );
                attach_extra_headers(&mut resp, &extra_headers);
                resp
            }
            Err(fault) => fault_response(client_format, &fault),
        }
    } else {
        let Some(mut cx) = req_guard.take() else {
            return fault_response(client_format, &Fault::internal("missing request context"));
        };
        let prior_messages = cx.request.messages.clone();
        let store_opt = cx.request.store;

        let (mut tx, rx) =
            tokio::sync::oneshot::channel::<(ClientContext, Result<AssembledResponse, Fault>)>();
        let state_bg = state.clone();
        tokio::spawn(async move {
            let mut client_disconnected = false;
            let exec_res = {
                let mut exec_fut = std::pin::pin!(state_bg.routing.execute_chat_with_permits(
                    &mut cx,
                    &state_bg.plugins,
                    permits
                ));

                tokio::select! {
                    res = &mut exec_fut => res,
                    _ = tx.closed() => {
                        client_disconnected = true;
                        match tokio::time::timeout(std::time::Duration::from_secs(60), exec_fut).await {
                            Ok(res) => res,
                            Err(_) => Err(Fault::provider_timeout("upstream timed out after client disconnect")),
                        }
                    }
                }
            };

            if !client_disconnected {
                match tx.send((cx, exec_res)) {
                    Ok(()) => return,
                    Err((returned_cx, returned_res)) => {
                        finalize_detached_chat_disconnect(
                            &state_bg,
                            returned_cx,
                            start,
                            returned_res,
                        )
                        .await;
                        return;
                    }
                }
            }

            finalize_detached_chat_disconnect(&state_bg, cx, start, exec_res).await;
        });

        let Ok((mut cx, exec_res)) = rx.await else {
            return fault_response(
                client_format,
                &Fault::internal("request execution task terminated"),
            );
        };
        match exec_res {
            Ok(mut assembled) => {
                if assembled.id.is_empty() {
                    assembled.id = format!("resp_{}", uuid::Uuid::new_v4().simple());
                }
                cx.latency_ms = start.elapsed().as_millis() as u64;
                if let (Some(pid), Some(m)) = (&cx.final_provider_id, &cx.final_model) {
                    let snap = state.store.snapshot();
                    cx.estimated_cost_usd = estimate_cost_usd(&snap, pid, m, cx.usage);
                }

                if client_format == ApiFormat::OpenAiResponses {
                    if let Some(ref rs) = state.responses_state {
                        rs.save_turn(
                            cx.key_profile.as_ref().map(|p| p.key_id.as_str()),
                            &assembled.id,
                            &assembled.model,
                            &prior_messages,
                            &assembled,
                            store_opt,
                        );
                    }
                }

                let extra_headers = cx.response_headers.clone();
                let wire_json = match try_encode_chat_response(client_format, &assembled) {
                    Ok(v) => v,
                    Err(fault) => {
                        cx.status_code = fault.status.as_u16();
                        cx.outcome = RequestOutcome::Error;
                        cx.error_code = Some(fault.code.clone());
                        let resp = fault_response(client_format, &fault);
                        let plugins = state.plugins.clone();
                        tokio::spawn(async move {
                            for p in plugins.iter() {
                                p.on_client_end(&cx, &Err(fault.clone())).await;
                            }
                        });
                        return resp;
                    }
                };
                cx.assembled_response = Some(assembled);
                let plugins = state.plugins.clone();
                tokio::spawn(async move {
                    for p in plugins.iter() {
                        p.on_client_end(&cx, &Ok(())).await;
                    }
                });
                let mut resp = (StatusCode::OK, Json(wire_json)).into_response();
                attach_extra_headers(&mut resp, &extra_headers);
                resp
            }
            Err(fault) => {
                cx.latency_ms = start.elapsed().as_millis() as u64;
                let resp = fault_response(client_format, &fault);
                let plugins = state.plugins.clone();
                tokio::spawn(async move {
                    for p in plugins.iter() {
                        p.on_client_end(&cx, &Err(fault.clone())).await;
                    }
                });
                resp
            }
        }
    }
}

async fn finalize_detached_chat_disconnect(
    state: &AppState,
    mut cx: ClientContext,
    start: Instant,
    exec_res: Result<AssembledResponse, Fault>,
) {
    cx.latency_ms = start.elapsed().as_millis() as u64;
    if !cx.upstream_dispatched {
        let err = exec_res.err().unwrap_or_else(|| {
            Fault::new(
                rrouter_core::FaultKind::Client,
                StatusCode::from_u16(499).unwrap_or(StatusCode::BAD_REQUEST),
                "client_disconnect",
                "client disconnected before upstream dispatch",
            )
        });
        cx.outcome = RequestOutcome::ClientDisconnect;
        cx.error_code = Some("client_disconnect".to_string());
        for p in state.plugins.iter() {
            p.on_client_end(&cx, &Err(err.clone())).await;
        }
        return;
    }

    let had_real_usage = exec_res.is_ok() && cx.usage.is_some();
    if !had_real_usage {
        let est_in = estimate_request_input_tokens(&cx.request).max(1);
        let est_out = cx
            .request
            .options
            .max_output_tokens
            .unwrap_or(DEFAULT_ESTIMATED_OUTPUT_TOKENS);
        let usage = Usage::new(est_in, est_out);
        cx.usage = Some(usage);
        if let (Some(pid), Some(kid)) = (&cx.final_provider_id, &cx.provider_key_id) {
            state
                .routing
                .key_pools()
                .record_tokens(pid, kid, usage.total_tokens());
        }
    }
    if let (Some(pid), Some(m)) = (&cx.final_provider_id, &cx.final_model) {
        let snap = state.store.snapshot();
        cx.estimated_cost_usd = estimate_cost_usd(&snap, pid, m, cx.usage);
    }
    cx.outcome = RequestOutcome::ClientDisconnect;
    cx.error_code = Some("client_disconnect".to_string());
    for p in state.plugins.iter() {
        p.on_client_end(&cx, &Ok(())).await;
    }
}

pub async fn list_models_openai(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
) -> Response {
    if let Err(e) = authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
        return fault_response(ApiFormat::OpenAiChat, &e);
    }
    let snap = state.store.snapshot();
    let mut data: Vec<Value> = Vec::new();
    for r in snap.routes.values().filter(|r| r.enabled) {
        data.push(json!({
            "id": r.name,
            "object": "model",
            "owned_by": "rrouter-route",
        }));
    }
    for p in snap.providers.values().filter(|p| p.enabled) {
        for m in &p.models {
            data.push(json!({
                "id": format!("{}/{m}", p.id),
                "object": "model",
                "owned_by": p.id,
            }));
        }
    }
    data.sort_by(|a, b| {
        a.get("id")
            .and_then(Value::as_str)
            .cmp(&b.get("id").and_then(Value::as_str))
    });
    (
        StatusCode::OK,
        Json(json!({ "object": "list", "data": data })),
    )
        .into_response()
}

pub async fn list_models_gemini(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
) -> Response {
    if let Err(e) = authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
        return fault_response(ApiFormat::Gemini, &e);
    }
    let snap = state.store.snapshot();
    let mut models: Vec<Value> = Vec::new();
    for r in snap.routes.values().filter(|r| r.enabled) {
        models.push(json!({
            "name": format!("models/{}", r.name),
            "displayName": r.name,
            "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
        }));
    }
    for p in snap.providers.values().filter(|p| p.enabled) {
        for m in &p.models {
            models.push(json!({
                "name": format!("models/{}/{m}", p.id),
                "displayName": format!("{}/{m}", p.id),
                "supportedGenerationMethods": ["generateContent", "streamGenerateContent"],
            }));
        }
    }
    (StatusCode::OK, Json(json!({ "models": models }))).into_response()
}
