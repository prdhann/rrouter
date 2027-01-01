use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use chrono::Utc;
use futures_util::StreamExt;
use rrouter_core::{
    ApiFormat, EmbeddingInput, EmbeddingRequest, Fault, KeyProfile, RequestLogEntry,
    RequestOutcome, Usage, VideoJobRecord,
};
use rrouter_formats::media::{
    decode_embedding_request, decode_image_gen_request, decode_speech_request,
    decode_video_create_request, encode_embedding_request, encode_image_gen_request,
    encode_speech_request, encode_video_create_request,
};
use rrouter_plugins::{
    estimate_cost_usd, estimate_image_cost_usd, estimate_speech_cost_usd, estimate_text_tokens,
    estimate_transcription_cost_usd_with_bytes, estimate_video_cost_usd, BudgetReservationGuard,
    PickOutcome,
};
use rrouter_upstream::ByteStream;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::ai::{fault_response, ClientQuery};
use crate::auth::{authenticate_client, extract_session_id};
use crate::AppState;

fn estimate_embedding_input_tokens(req: &EmbeddingRequest) -> u64 {
    match &req.input {
        EmbeddingInput::Single(s) => estimate_text_tokens(s.len()).max(1),
        EmbeddingInput::Multiple(v) => v
            .iter()
            .map(|s| estimate_text_tokens(s.len()).max(1))
            .sum::<u64>()
            .max(1),
        EmbeddingInput::Tokens(v) => (v.len() as u64).max(1),
        EmbeddingInput::TokenBatches(vv) => vv.iter().map(|v| v.len() as u64).sum::<u64>().max(1),
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_detached_media<F, Fut>(
    state: Arc<AppState>,
    request_id: String,
    key_profile: Option<KeyProfile>,
    session_id: Option<String>,
    endpoint: &'static str,
    route_name: String,
    requested_model: String,
    est_tokens: u64,
    est_usd: f64,
    started: Instant,
    budget_guard: Option<BudgetReservationGuard>,
    work: F,
) -> Response
where
    F: FnOnce(Arc<AtomicBool>, Arc<AtomicBool>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Response> + Send + 'static,
{
    let (mut tx, rx) = tokio::sync::oneshot::channel::<Response>();
    tokio::spawn(async move {
        let _budget_guard = budget_guard;
        let dispatched = Arc::new(AtomicBool::new(false));
        let client_disconnected = Arc::new(AtomicBool::new(false));
        let mut fut = std::pin::pin!(work(dispatched.clone(), client_disconnected.clone()));

        let res = tokio::select! {
            resp = &mut fut => Some(resp),
            _ = tx.closed() => {
                client_disconnected.store(true, Ordering::SeqCst);
                tokio::time::timeout(Duration::from_secs(60), fut).await.ok()
            }
        };

        if let Some(resp) = res {
            let _ = tx.send(resp);
        } else if dispatched.load(Ordering::SeqCst) {
            record_media_log(
                &state,
                &request_id,
                key_profile.as_ref(),
                session_id,
                endpoint,
                &route_name,
                "none",
                None,
                &requested_model,
                499,
                RequestOutcome::ClientDisconnect,
                1,
                started.elapsed().as_millis() as u64,
                (est_tokens > 0).then_some(est_tokens),
                (est_usd > 0.0).then_some(est_usd),
                Some("client_disconnect".to_string()),
            );
        }
    });

    rx.await.unwrap_or_else(|_| {
        fault_response(
            ApiFormat::OpenAiChat,
            &Fault::internal("media request task terminated"),
        )
    })
}

pub async fn embeddings_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    let start = Instant::now();
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let session_id = extract_session_id(&headers);
    let req = match decode_embedding_request(&body) {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let resolved = match state
        .routing
        .resolve_route(&req.model, key_profile.as_ref(), false)
    {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };

    let snap = state.store.snapshot();
    let request_id = uuid::Uuid::new_v4().to_string();
    let est_tokens = estimate_embedding_input_tokens(&req);
    let est_usd = resolved
        .targets
        .iter()
        .filter(|t| {
            snap.providers
                .get(&t.provider_id)
                .is_some_and(|p| p.enabled)
        })
        .filter_map(|t| {
            estimate_cost_usd(
                &snap,
                &t.provider_id,
                &t.model,
                Some(Usage::new(est_tokens, 0)),
            )
        })
        .fold(0.0_f64, f64::max);

    let (budget_warn, budget_guard) = if let Some(ref prof) = key_profile {
        match state
            .budget
            .reserve_client_limits_guard(&request_id, prof, est_tokens, est_usd)
        {
            Ok((w, g)) => (w, Some(g)),
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        (None, None)
    };

    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = if let Some(ref prof) = key_profile {
        match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        None
    };

    let state_bg = state.clone();
    let req_id_bg = request_id.clone();
    let kp_bg = key_profile.clone();
    let sid_bg = session_id.clone();
    let route_name = resolved.route_name.clone();
    let req_model = req.model.clone();

    run_detached_media(
        state,
        request_id,
        key_profile,
        session_id,
        "/v1/embeddings",
        route_name,
        req_model,
        est_tokens,
        est_usd,
        start,
        budget_guard,
        move |dispatched, disconnected| async move {
            let (_g, _k) = (_g, _k);
            let mut last_err = None;
            for (idx, target) in resolved
                .targets
                .iter()
                .take(resolved.tries.max(1))
                .enumerate()
            {
                let Some(provider) = snap.providers.get(&target.provider_id) else {
                    continue;
                };
                let payload = encode_embedding_request(&req, &target.model);
                dispatched.store(true, Ordering::SeqCst);
                match run_with_provider_key_pool(
                    &state_bg,
                    &snap,
                    provider,
                    &target.model,
                    |auth| {
                        let upstream = state_bg.upstream.clone();
                        let provider = provider.clone();
                        let payload = payload.clone();
                        async move {
                            upstream
                                .send_json(
                                    &provider,
                                    http::Method::POST,
                                    "/v1/embeddings",
                                    Some(&payload),
                                    &auth,
                                )
                                .await
                        }
                    },
                )
                .await
                {
                    Ok((up, provider_key_id, key_attempts)) => {
                        state_bg.routing.record_success(&provider.id, up.latency_ms);
                        let input_toks = up
                            .body
                            .get("usage")
                            .and_then(|u| u.get("prompt_tokens").or_else(|| u.get("total_tokens")))
                            .and_then(Value::as_u64)
                            .or(Some(est_tokens));
                        let cost = input_toks.and_then(|n| {
                            let u = Usage {
                                input_tokens: n,
                                ..Default::default()
                            };
                            estimate_cost_usd(&snap, &provider.id, &target.model, Some(u))
                        });
                        let is_disc = disconnected.load(Ordering::SeqCst);
                        let outcome = if is_disc {
                            RequestOutcome::ClientDisconnect
                        } else if idx == 0 {
                            RequestOutcome::Ok
                        } else {
                            RequestOutcome::FallbackOk
                        };
                        record_media_log(
                            &state_bg,
                            &req_id_bg,
                            kp_bg.as_ref(),
                            sid_bg,
                            "/v1/embeddings",
                            &resolved.route_name,
                            &provider.id,
                            provider_key_id.as_deref(),
                            &target.model,
                            200,
                            outcome,
                            (idx as u32) + key_attempts,
                            start.elapsed().as_millis() as u64,
                            input_toks,
                            cost,
                            is_disc.then(|| "client_disconnect".to_string()),
                        );
                        let mut resp = (StatusCode::OK, Json(up.body)).into_response();
                        attach_budget_warning(&mut resp, budget_warn.as_deref());
                        return resp;
                    }
                    Err(e) => {
                        let allow_fb = e.allows_fallback();
                        last_err = Some(e);
                        if !allow_fb {
                            break;
                        }
                    }
                }
            }
            let err = last_err.unwrap_or_else(|| Fault::internal("embedding request failed"));
            let is_disc = disconnected.load(Ordering::SeqCst) && dispatched.load(Ordering::SeqCst);
            record_media_log(
                &state_bg,
                &req_id_bg,
                kp_bg.as_ref(),
                sid_bg,
                "/v1/embeddings",
                &resolved.route_name,
                "none",
                None,
                &req.model,
                if is_disc { 499 } else { err.status.as_u16() },
                if is_disc {
                    RequestOutcome::ClientDisconnect
                } else {
                    RequestOutcome::Error
                },
                1,
                start.elapsed().as_millis() as u64,
                is_disc.then_some(est_tokens),
                (is_disc && est_usd > 0.0).then_some(est_usd),
                Some(if is_disc {
                    "client_disconnect".to_string()
                } else {
                    err.code.clone()
                }),
            );
            fault_response(ApiFormat::OpenAiChat, &err)
        },
    )
    .await
}

pub async fn images_generations_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    let start = Instant::now();
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let session_id = extract_session_id(&headers);
    let req = match decode_image_gen_request(&body) {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let resolved = match state
        .routing
        .resolve_route(&req.model, key_profile.as_ref(), false)
    {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };

    let snap = state.store.snapshot();
    let request_id = uuid::Uuid::new_v4().to_string();
    let est_usd = resolved
        .targets
        .iter()
        .filter(|t| {
            snap.providers
                .get(&t.provider_id)
                .is_some_and(|p| p.enabled)
        })
        .filter_map(|t| {
            estimate_image_cost_usd(&snap, &t.provider_id, &t.model, req.n.unwrap_or(1))
        })
        .fold(0.0_f64, f64::max);

    let (budget_warn, budget_guard) = if let Some(ref prof) = key_profile {
        match state
            .budget
            .reserve_client_limits_guard(&request_id, prof, 0, est_usd)
        {
            Ok((w, g)) => (w, Some(g)),
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        (None, None)
    };

    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = match key_profile {
        Some(ref prof) => match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        },
        None => None,
    };

    let state_bg = state.clone();
    let req_id_bg = request_id.clone();
    let kp_bg = key_profile.clone();
    let sid_bg = session_id.clone();
    let route_name = resolved.route_name.clone();
    let req_model = req.model.clone();

    run_detached_media(
        state,
        request_id,
        key_profile,
        session_id,
        "/v1/images/generations",
        route_name,
        req_model,
        0,
        est_usd,
        start,
        budget_guard,
        move |dispatched, disconnected| async move {
            let (_g, _k) = (_g, _k);
            let mut last_err = None;
            for (idx, target) in resolved
                .targets
                .iter()
                .take(resolved.tries.max(1))
                .enumerate()
            {
                let Some(provider) = snap.providers.get(&target.provider_id) else {
                    continue;
                };
                let payload = encode_image_gen_request(&req, &target.model);
                dispatched.store(true, Ordering::SeqCst);
                match run_with_provider_key_pool(
                    &state_bg,
                    &snap,
                    provider,
                    &target.model,
                    |auth| {
                        let upstream = state_bg.upstream.clone();
                        let provider = provider.clone();
                        let payload = payload.clone();
                        async move {
                            upstream
                                .send_json(
                                    &provider,
                                    http::Method::POST,
                                    "/v1/images/generations",
                                    Some(&payload),
                                    &auth,
                                )
                                .await
                        }
                    },
                )
                .await
                {
                    Ok((up, provider_key_id, key_attempts)) => {
                        state_bg.routing.record_success(&provider.id, up.latency_ms);
                        let cost = estimate_image_cost_usd(
                            &snap,
                            &provider.id,
                            &target.model,
                            req.n.unwrap_or(1),
                        );
                        let is_disc = disconnected.load(Ordering::SeqCst);
                        let outcome = if is_disc {
                            RequestOutcome::ClientDisconnect
                        } else if idx == 0 {
                            RequestOutcome::Ok
                        } else {
                            RequestOutcome::FallbackOk
                        };
                        record_media_log(
                            &state_bg,
                            &req_id_bg,
                            kp_bg.as_ref(),
                            sid_bg,
                            "/v1/images/generations",
                            &resolved.route_name,
                            &provider.id,
                            provider_key_id.as_deref(),
                            &target.model,
                            200,
                            outcome,
                            (idx as u32) + key_attempts,
                            start.elapsed().as_millis() as u64,
                            None,
                            cost,
                            is_disc.then(|| "client_disconnect".to_string()),
                        );
                        let mut resp = (StatusCode::OK, Json(up.body)).into_response();
                        attach_budget_warning(&mut resp, budget_warn.as_deref());
                        return resp;
                    }
                    Err(e) => {
                        let allow_fb = e.allows_fallback();
                        last_err = Some(e);
                        if !allow_fb {
                            break;
                        }
                    }
                }
            }
            let err = last_err.unwrap_or_else(|| Fault::internal("image generation failed"));
            let is_disc = disconnected.load(Ordering::SeqCst) && dispatched.load(Ordering::SeqCst);
            record_media_log(
                &state_bg,
                &req_id_bg,
                kp_bg.as_ref(),
                sid_bg,
                "/v1/images/generations",
                &resolved.route_name,
                "none",
                None,
                &req.model,
                if is_disc { 499 } else { err.status.as_u16() },
                if is_disc {
                    RequestOutcome::ClientDisconnect
                } else {
                    RequestOutcome::Error
                },
                1,
                start.elapsed().as_millis() as u64,
                None,
                (is_disc && est_usd > 0.0).then_some(est_usd),
                Some(if is_disc {
                    "client_disconnect".to_string()
                } else {
                    err.code.clone()
                }),
            );
            fault_response(ApiFormat::OpenAiChat, &err)
        },
    )
    .await
}

pub async fn audio_speech_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    let start = Instant::now();
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let session_id = extract_session_id(&headers);
    let req = match decode_speech_request(&body) {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let resolved = match state
        .routing
        .resolve_route(&req.model, key_profile.as_ref(), false)
    {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };

    let snap = state.store.snapshot();
    let request_id = uuid::Uuid::new_v4().to_string();
    let char_count = req.input.chars().count();
    let est_usd = resolved
        .targets
        .iter()
        .filter(|t| {
            snap.providers
                .get(&t.provider_id)
                .is_some_and(|p| p.enabled)
        })
        .filter_map(|t| estimate_speech_cost_usd(&snap, &t.provider_id, &t.model, char_count))
        .fold(0.0_f64, f64::max);

    let (budget_warn, budget_guard) = if let Some(ref prof) = key_profile {
        match state
            .budget
            .reserve_client_limits_guard(&request_id, prof, 0, est_usd)
        {
            Ok((w, g)) => (w, Some(g)),
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        (None, None)
    };

    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = match key_profile {
        Some(ref prof) => match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        },
        None => None,
    };

    let state_bg = state.clone();
    let req_id_bg = request_id.clone();
    let kp_bg = key_profile.clone();
    let sid_bg = session_id.clone();
    let route_name = resolved.route_name.clone();
    let req_model = req.model.clone();

    run_detached_media(
        state,
        request_id,
        key_profile,
        session_id,
        "/v1/audio/speech",
        route_name,
        req_model,
        0,
        est_usd,
        start,
        budget_guard,
        move |dispatched, disconnected| async move {
            let mut last_err = None;
            for (idx, target) in resolved
                .targets
                .iter()
                .take(resolved.tries.max(1))
                .enumerate()
            {
                let Some(provider) = snap.providers.get(&target.provider_id) else {
                    continue;
                };
                let payload = encode_speech_request(&req, &target.model);
                dispatched.store(true, Ordering::SeqCst);
                match run_with_provider_key_pool(
                    &state_bg,
                    &snap,
                    provider,
                    &target.model,
                    |auth| {
                        let upstream = state_bg.upstream.clone();
                        let provider = provider.clone();
                        let payload = payload.clone();
                        async move {
                            upstream
                                .send_binary_stream(
                                    &provider,
                                    http::Method::POST,
                                    "/v1/audio/speech",
                                    Some(&payload),
                                    &auth,
                                )
                                .await
                        }
                    },
                )
                .await
                {
                    Ok((bin, provider_key_id, key_attempts)) => {
                        state_bg
                            .routing
                            .record_success(&provider.id, start.elapsed().as_millis() as u64);
                        let cost = estimate_speech_cost_usd(
                            &snap,
                            &provider.id,
                            &target.model,
                            char_count,
                        );
                        let is_disc = disconnected.load(Ordering::SeqCst);
                        let outcome = if is_disc {
                            RequestOutcome::ClientDisconnect
                        } else if idx == 0 {
                            RequestOutcome::Ok
                        } else {
                            RequestOutcome::FallbackOk
                        };
                        record_media_log(
                            &state_bg,
                            &req_id_bg,
                            kp_bg.as_ref(),
                            sid_bg,
                            "/v1/audio/speech",
                            &resolved.route_name,
                            &provider.id,
                            provider_key_id.as_deref(),
                            &target.model,
                            bin.status.as_u16(),
                            outcome,
                            (idx as u32) + key_attempts,
                            start.elapsed().as_millis() as u64,
                            None,
                            cost,
                            is_disc.then(|| "client_disconnect".to_string()),
                        );

                        let held = (_g, _k);
                        let body_stream = bin.stream.map(move |chunk| {
                            let _ = &held;
                            chunk
                        });
                        let mut resp = Response::new(Body::from_stream(body_stream));
                        *resp.status_mut() = bin.status;
                        if let Ok(ct) = header::HeaderValue::from_str(&bin.content_type) {
                            resp.headers_mut().insert(header::CONTENT_TYPE, ct);
                        }
                        attach_budget_warning(&mut resp, budget_warn.as_deref());
                        return resp;
                    }
                    Err(e) => {
                        let allow_fb = e.allows_fallback();
                        last_err = Some(e);
                        if !allow_fb {
                            break;
                        }
                    }
                }
            }
            let err = last_err.unwrap_or_else(|| Fault::internal("speech synthesis failed"));
            let is_disc = disconnected.load(Ordering::SeqCst) && dispatched.load(Ordering::SeqCst);
            record_media_log(
                &state_bg,
                &req_id_bg,
                kp_bg.as_ref(),
                sid_bg,
                "/v1/audio/speech",
                &resolved.route_name,
                "none",
                None,
                &req.model,
                if is_disc { 499 } else { err.status.as_u16() },
                if is_disc {
                    RequestOutcome::ClientDisconnect
                } else {
                    RequestOutcome::Error
                },
                1,
                start.elapsed().as_millis() as u64,
                None,
                (is_disc && est_usd > 0.0).then_some(est_usd),
                Some(if is_disc {
                    "client_disconnect".to_string()
                } else {
                    err.code.clone()
                }),
            );
            fault_response(ApiFormat::OpenAiChat, &err)
        },
    )
    .await
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct TranscriptionQuery {
    pub key: Option<String>,

    pub model: Option<String>,
}

pub async fn audio_transcriptions_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<TranscriptionQuery>,
    body: Body,
) -> Response {
    let start = Instant::now();
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let session_id = extract_session_id(&headers);
    let budget_warn = if let Some(ref prof) = key_profile {
        match state.budget.check_client_limits(prof) {
            Ok(w) => w,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        None
    };

    let _upload_permit = match state.upload_semaphore.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => {
            return fault_response(
                ApiFormat::OpenAiChat,
                &Fault::rate_limited(
                    "concurrent audio upload limit reached",
                    Some(std::time::Duration::from_secs(2)),
                ),
            );
        }
    };

    if let Some(cl) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
    {
        if cl > state.boot.max_upload_bytes {
            return fault_response(
                ApiFormat::OpenAiChat,
                &Fault::bad_request("audio upload exceeds max_upload_bytes limit"),
            );
        }
    }

    let content_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("multipart/form-data")
        .to_string();

    let raw_bytes = match axum::body::to_bytes(body, state.boot.max_upload_bytes).await {
        Ok(b) => b,
        Err(_) => {
            return fault_response(
                ApiFormat::OpenAiChat,
                &Fault::bad_request("audio upload exceeds max_upload_bytes limit"),
            );
        }
    };

    let model_hint = headers
        .get("x-rrouter-model")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or(query.model)
        .or_else(|| extract_multipart_model(&raw_bytes, &content_type))
        .or_else(|| key_profile.as_ref().and_then(|p| p.default_route.clone()))
        .unwrap_or_else(|| "whisper-1".to_string());

    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = match key_profile {
        Some(ref prof) => match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        },
        None => None,
    };
    let resolved = match state
        .routing
        .resolve_route(&model_hint, key_profile.as_ref(), false)
    {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };

    let snap = state.store.snapshot();
    let request_id = uuid::Uuid::new_v4().to_string();
    let est_usd = resolved
        .targets
        .iter()
        .filter(|t| {
            snap.providers
                .get(&t.provider_id)
                .is_some_and(|p| p.enabled)
        })
        .filter_map(|t| {
            estimate_transcription_cost_usd_with_bytes(
                &snap,
                &t.provider_id,
                &t.model,
                None,
                (!raw_bytes.is_empty()).then_some(raw_bytes.len()),
            )
        })
        .fold(0.0_f64, f64::max);

    let (budget_warn, budget_guard) = if let Some(ref prof) = key_profile {
        match state
            .budget
            .reserve_client_limits_guard(&request_id, prof, 0, est_usd)
        {
            Ok((w, g)) => (w.or(budget_warn), Some(g)),
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        (budget_warn, None)
    };

    let state_bg = state.clone();
    let req_id_bg = request_id.clone();
    let kp_bg = key_profile.clone();
    let sid_bg = session_id.clone();
    let route_name = resolved.route_name.clone();
    let model_hint_bg = model_hint.clone();

    run_detached_media(
        state,
        request_id,
        key_profile,
        session_id,
        "/v1/audio/transcriptions",
        route_name,
        model_hint_bg,
        0,
        est_usd,
        start,
        budget_guard,
        move |dispatched, disconnected| async move {
            let (_upload_permit, _g, _k) = (_upload_permit, _g, _k);
            let max_tries = resolved.tries.max(1).min(resolved.targets.len());
            let mut last_err = None;
            for (idx, target) in resolved.targets.iter().take(max_tries).enumerate() {
                let Some(provider) = snap.providers.get(&target.provider_id) else {
                    continue;
                };
                let chunk = rewrite_multipart_model(&raw_bytes, &content_type, &target.model);
                let uploaded_len = chunk.len();
                dispatched.store(true, Ordering::SeqCst);
                match run_with_provider_key_pool(
                    &state_bg,
                    &snap,
                    provider,
                    &target.model,
                    |auth| {
                        let upstream = state_bg.upstream.clone();
                        let provider = provider.clone();
                        let ct = content_type.clone();
                        let body_chunk = chunk.clone();
                        async move {
                            let replay_stream: ByteStream =
                                Box::pin(futures_util::stream::once(async move { Ok(body_chunk) }));
                            upstream
                                .send_raw_stream_post(
                                    &provider,
                                    "/v1/audio/transcriptions",
                                    &ct,
                                    replay_stream,
                                    &auth,
                                )
                                .await
                        }
                    },
                )
                .await
                {
                    Ok((up, provider_key_id, key_attempts)) => {
                        state_bg.routing.record_success(&provider.id, up.latency_ms);
                        let dur = up.body.get("duration").and_then(Value::as_f64);
                        let cost = estimate_transcription_cost_usd_with_bytes(
                            &snap,
                            &provider.id,
                            &target.model,
                            dur,
                            (uploaded_len > 0).then_some(uploaded_len),
                        );
                        let is_disc = disconnected.load(Ordering::SeqCst);
                        let outcome = if is_disc {
                            RequestOutcome::ClientDisconnect
                        } else if idx == 0 {
                            RequestOutcome::Ok
                        } else {
                            RequestOutcome::FallbackOk
                        };
                        record_media_log(
                            &state_bg,
                            &req_id_bg,
                            kp_bg.as_ref(),
                            sid_bg,
                            "/v1/audio/transcriptions",
                            &resolved.route_name,
                            &provider.id,
                            provider_key_id.as_deref(),
                            &target.model,
                            200,
                            outcome,
                            (idx as u32) + key_attempts,
                            start.elapsed().as_millis() as u64,
                            None,
                            cost,
                            is_disc.then(|| "client_disconnect".to_string()),
                        );
                        let mut resp = (StatusCode::OK, Json(up.body)).into_response();
                        attach_budget_warning(&mut resp, budget_warn.as_deref());
                        return resp;
                    }
                    Err(e) => {
                        let allow_fb = e.allows_fallback();
                        last_err = Some(e);
                        if !allow_fb {
                            break;
                        }
                    }
                }
            }
            let err = last_err.unwrap_or_else(|| Fault::internal("audio transcription failed"));
            let is_disc = disconnected.load(Ordering::SeqCst) && dispatched.load(Ordering::SeqCst);
            record_media_log(
                &state_bg,
                &req_id_bg,
                kp_bg.as_ref(),
                sid_bg,
                "/v1/audio/transcriptions",
                &resolved.route_name,
                "none",
                None,
                &model_hint,
                if is_disc { 499 } else { err.status.as_u16() },
                if is_disc {
                    RequestOutcome::ClientDisconnect
                } else {
                    RequestOutcome::Error
                },
                max_tries as u32,
                start.elapsed().as_millis() as u64,
                None,
                (is_disc && est_usd > 0.0).then_some(est_usd),
                Some(if is_disc {
                    "client_disconnect".to_string()
                } else {
                    err.code.clone()
                }),
            );
            fault_response(ApiFormat::OpenAiChat, &err)
        },
    )
    .await
}

pub async fn video_create_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
    body: Bytes,
) -> Response {
    let start = Instant::now();
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let session_id = extract_session_id(&headers);
    let req = match decode_video_create_request(&body) {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let resolved = match state
        .routing
        .resolve_route(&req.model, key_profile.as_ref(), false)
    {
        Ok(r) => r,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };

    let snap = state.store.snapshot();
    let request_id = uuid::Uuid::new_v4().to_string();
    let est_usd = resolved
        .targets
        .iter()
        .filter(|t| {
            snap.providers
                .get(&t.provider_id)
                .is_some_and(|p| p.enabled)
        })
        .filter_map(|t| {
            estimate_video_cost_usd(
                &snap,
                &t.provider_id,
                &t.model,
                req.seconds.map(|s| s as f64),
            )
        })
        .fold(0.0_f64, f64::max);

    let (budget_warn, budget_guard) = if let Some(ref prof) = key_profile {
        match state
            .budget
            .reserve_client_limits_guard(&request_id, prof, 0, est_usd)
        {
            Ok((w, g)) => (w, Some(g)),
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        }
    } else {
        (None, None)
    };
    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = match key_profile {
        Some(ref prof) => match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        },
        None => None,
    };

    let state_bg = state.clone();
    let req_id_bg = request_id.clone();
    let kp_bg = key_profile.clone();
    let sid_bg = session_id.clone();
    let route_name = resolved.route_name.clone();
    let req_model = req.model.clone();

    run_detached_media(
        state,
        request_id,
        key_profile,
        session_id,
        "/v1/videos",
        route_name,
        req_model,
        0,
        est_usd,
        start,
        budget_guard,
        move |dispatched, disconnected| async move {
            let (_g, _k) = (_g, _k);
            let mut last_err = None;
            for (idx, target) in resolved
                .targets
                .iter()
                .take(resolved.tries.max(1))
                .enumerate()
            {
                let Some(provider) = snap.providers.get(&target.provider_id) else {
                    continue;
                };
                let payload = encode_video_create_request(&req, &target.model);
                dispatched.store(true, Ordering::SeqCst);
                match run_with_provider_key_pool(
                    &state_bg,
                    &snap,
                    provider,
                    &target.model,
                    |auth| {
                        let upstream = state_bg.upstream.clone();
                        let provider = provider.clone();
                        let payload = payload.clone();
                        async move {
                            upstream
                                .send_json(
                                    &provider,
                                    http::Method::POST,
                                    "/v1/videos",
                                    Some(&payload),
                                    &auth,
                                )
                                .await
                        }
                    },
                )
                .await
                {
                    Ok((up, provider_key_id, key_attempts)) => {
                        state_bg.routing.record_success(&provider.id, up.latency_ms);
                        let upstream_job_id = match up.body.get("id").and_then(Value::as_str) {
                            Some(id)
                                if rrouter_core::validate_url_path_segment(
                                    id,
                                    "upstream_job_id",
                                )
                                .is_ok() =>
                            {
                                id.to_string()
                            }
                            _ => {
                                let err = Fault::provider_network(
                                    "upstream returned missing or invalid video job id",
                                );
                                record_media_log(
                                    &state_bg,
                                    &req_id_bg,
                                    kp_bg.as_ref(),
                                    sid_bg,
                                    "/v1/videos",
                                    &resolved.route_name,
                                    &provider.id,
                                    provider_key_id.as_deref(),
                                    &target.model,
                                    err.status.as_u16(),
                                    RequestOutcome::Error,
                                    (idx as u32) + key_attempts,
                                    start.elapsed().as_millis() as u64,
                                    None,
                                    None,
                                    Some(err.code.clone()),
                                );
                                return fault_response(ApiFormat::OpenAiChat, &err);
                            }
                        };
                        let status_str = up
                            .body
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("queued")
                            .to_string();
                        let gateway_id = format!("vid_{}", uuid::Uuid::new_v4().simple());
                        let now = Utc::now();
                        let job = VideoJobRecord {
                            id: gateway_id.clone(),
                            provider_id: provider.id.clone(),
                            upstream_job_id,
                            model: target.model.clone(),
                            status: status_str.clone(),

                            key_name: kp_bg.as_ref().map(|p| p.key_id.clone()),
                            created_at: now,
                            updated_at: now,
                            metadata_json: serde_json::to_string(&up.body).ok(),
                        };
                        if let Err(err) = state_bg.store.insert_video_job_async(&job).await {
                            record_media_log(
                                &state_bg,
                                &req_id_bg,
                                kp_bg.as_ref(),
                                sid_bg,
                                "/v1/videos",
                                &resolved.route_name,
                                &provider.id,
                                provider_key_id.as_deref(),
                                &target.model,
                                err.status.as_u16(),
                                RequestOutcome::Error,
                                (idx as u32) + key_attempts,
                                start.elapsed().as_millis() as u64,
                                None,
                                None,
                                Some(err.code.clone()),
                            );
                            return fault_response(ApiFormat::OpenAiChat, &err);
                        }
                        let cost = estimate_video_cost_usd(
                            &snap,
                            &provider.id,
                            &target.model,
                            req.seconds.map(|s| s as f64),
                        );
                        let is_disc = disconnected.load(Ordering::SeqCst);
                        let outcome = if is_disc {
                            RequestOutcome::ClientDisconnect
                        } else if idx == 0 {
                            RequestOutcome::Ok
                        } else {
                            RequestOutcome::FallbackOk
                        };
                        record_media_log(
                            &state_bg,
                            &req_id_bg,
                            kp_bg.as_ref(),
                            sid_bg,
                            "/v1/videos",
                            &resolved.route_name,
                            &provider.id,
                            provider_key_id.as_deref(),
                            &target.model,
                            200,
                            outcome,
                            (idx as u32) + key_attempts,
                            start.elapsed().as_millis() as u64,
                            None,
                            cost,
                            is_disc.then(|| "client_disconnect".to_string()),
                        );
                        let mut resp_body = up.body;
                        if let Some(obj) = resp_body.as_object_mut() {
                            obj.insert("id".into(), json!(gateway_id));
                            obj.insert("provider".into(), json!(provider.id));
                        }
                        let mut resp = (StatusCode::OK, Json(resp_body)).into_response();
                        attach_budget_warning(&mut resp, budget_warn.as_deref());
                        return resp;
                    }
                    Err(e) => {
                        let allow_fb = e.allows_fallback();
                        last_err = Some(e);
                        if !allow_fb {
                            break;
                        }
                    }
                }
            }
            let e = last_err.unwrap_or_else(|| Fault::internal("video generation failed"));
            let is_disc = disconnected.load(Ordering::SeqCst) && dispatched.load(Ordering::SeqCst);
            record_media_log(
                &state_bg,
                &req_id_bg,
                kp_bg.as_ref(),
                sid_bg,
                "/v1/videos",
                &resolved.route_name,
                "none",
                None,
                &req.model,
                if is_disc { 499 } else { e.status.as_u16() },
                if is_disc {
                    RequestOutcome::ClientDisconnect
                } else {
                    RequestOutcome::Error
                },
                1,
                start.elapsed().as_millis() as u64,
                None,
                (is_disc && est_usd > 0.0).then_some(est_usd),
                Some(if is_disc {
                    "client_disconnect".to_string()
                } else {
                    e.code.clone()
                }),
            );
            fault_response(ApiFormat::OpenAiChat, &e)
        },
    )
    .await
}

pub async fn video_status_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
) -> Response {
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = match key_profile {
        Some(ref prof) => match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        },
        None => None,
    };
    let job = match state.store.get_video_job_async(&id).await {
        Ok(Some(j)) if owns_job(key_profile.as_ref(), &j) => j,
        Ok(_) => {
            return fault_response(
                ApiFormat::OpenAiChat,
                &Fault::not_found("video job not found"),
            )
        }
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let snap = state.store.snapshot();
    let Some(provider) = snap.providers.get(&job.provider_id) else {
        return fault_response(
            ApiFormat::OpenAiChat,
            &Fault::not_found("video job provider missing"),
        );
    };
    if let Err(e) = rrouter_core::validate_url_path_segment(&job.upstream_job_id, "upstream_job_id")
    {
        return fault_response(ApiFormat::OpenAiChat, &e);
    }
    let encoded_id = rrouter_core::percent_encode_path_segment(&job.upstream_job_id);
    let path = format!("/v1/videos/{encoded_id}");
    match run_with_provider_key_pool(&state, &snap, provider, &job.model, |auth| {
        let upstream = state.upstream.clone();
        let provider = provider.clone();
        let path = path.clone();
        async move {
            upstream
                .send_json(&provider, http::Method::GET, &path, None, &auth)
                .await
        }
    })
    .await
    {
        Ok((up, _, _)) => {
            let status_str = up
                .body
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or(&job.status);
            let meta = serde_json::to_string(&up.body).ok();
            let _ = state
                .store
                .update_video_job_status_async(&job.id, status_str, meta.as_deref())
                .await;
            let mut body = up.body;
            if let Some(obj) = body.as_object_mut() {
                obj.insert("id".into(), json!(job.id));
            }
            (StatusCode::OK, Json(body)).into_response()
        }
        Err(e) => fault_response(ApiFormat::OpenAiChat, &e),
    }
}

pub async fn video_content_handler(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<ClientQuery>,
) -> Response {
    let key_profile =
        match authenticate_client(&state.boot, &state.store, &headers, query.key.as_deref()) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        };
    let _g = match state.routing.acquire_global_permit() {
        Ok(p) => p,
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let _k = match key_profile {
        Some(ref prof) => match state.routing.acquire_key_permit(prof) {
            Ok(p) => p,
            Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
        },
        None => None,
    };
    let job = match state.store.get_video_job_async(&id).await {
        Ok(Some(j)) if owns_job(key_profile.as_ref(), &j) => j,
        Ok(_) => {
            return fault_response(
                ApiFormat::OpenAiChat,
                &Fault::not_found("video job not found"),
            )
        }
        Err(e) => return fault_response(ApiFormat::OpenAiChat, &e),
    };
    let snap = state.store.snapshot();
    let Some(provider) = snap.providers.get(&job.provider_id) else {
        return fault_response(
            ApiFormat::OpenAiChat,
            &Fault::not_found("video job provider missing"),
        );
    };
    if let Err(e) = rrouter_core::validate_url_path_segment(&job.upstream_job_id, "upstream_job_id")
    {
        return fault_response(ApiFormat::OpenAiChat, &e);
    }
    let encoded_id = rrouter_core::percent_encode_path_segment(&job.upstream_job_id);
    let path = format!("/v1/videos/{encoded_id}/content");
    match run_with_provider_key_pool(&state, &snap, provider, &job.model, |auth| {
        let upstream = state.upstream.clone();
        let provider = provider.clone();
        let path = path.clone();
        async move {
            upstream
                .send_binary_stream(&provider, http::Method::GET, &path, None, &auth)
                .await
        }
    })
    .await
    {
        Ok((bin, _, _)) => {
            let mut resp = Response::new(Body::from_stream(bin.stream));
            *resp.status_mut() = bin.status;
            if let Ok(ct) = header::HeaderValue::from_str(&bin.content_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            resp
        }
        Err(e) => fault_response(ApiFormat::OpenAiChat, &e),
    }
}

fn extract_boundary(content_type: &str) -> Option<String> {
    for param in content_type.split(';').skip(1) {
        let trimmed = param.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim().eq_ignore_ascii_case("boundary") {
                let unquoted = v.trim().trim_matches('"').trim();
                if !unquoted.is_empty() {
                    return Some(unquoted.to_string());
                }
            }
        }
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_model_part_headers(headers: &[u8]) -> bool {
    let text = String::from_utf8_lossy(headers);
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-disposition") {
                for seg in v.split(';') {
                    if let Some((pk, pv)) = seg.trim().split_once('=') {
                        if pk.trim().eq_ignore_ascii_case("name")
                            && pv.trim().trim_matches('"') == "model"
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn split_part_headers_body(part: &[u8]) -> Option<(&[u8], &[u8], &'static [u8])> {
    if let Some(pos) = find_subslice(part, b"\r\n\r\n") {
        return Some((&part[..pos], &part[pos + 4..], b"\r\n\r\n"));
    }
    if let Some(pos) = find_subslice(part, b"\n\n") {
        return Some((&part[..pos], &part[pos + 2..], b"\n\n"));
    }
    None
}

fn extract_multipart_model(raw: &[u8], content_type: &str) -> Option<String> {
    let boundary = extract_boundary(content_type)?;
    let delim = format!("--{boundary}").into_bytes();
    let mut pos = find_subslice(raw, &delim)?;
    while pos + delim.len() <= raw.len() {
        let after_delim = pos + delim.len();
        if raw[after_delim..].starts_with(b"--") {
            break;
        }
        let part_start = if raw[after_delim..].starts_with(b"\r\n") {
            after_delim + 2
        } else if raw[after_delim..].starts_with(b"\n") {
            after_delim + 1
        } else {
            after_delim
        };
        let next_rel = find_subslice(&raw[part_start..], &delim)?;
        let next_pos = part_start + next_rel;
        let part_end = if next_pos >= part_start + 2 && &raw[next_pos - 2..next_pos] == b"\r\n" {
            next_pos - 2
        } else if next_pos > part_start && &raw[next_pos - 1..next_pos] == b"\n" {
            next_pos - 1
        } else {
            next_pos
        };
        let part = &raw[part_start..part_end];
        if let Some((hdrs, body, _)) = split_part_headers_body(part) {
            if is_model_part_headers(hdrs) {
                let val = String::from_utf8_lossy(body).trim().to_string();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
        pos = next_pos;
    }
    None
}

fn rewrite_multipart_model(raw: &Bytes, content_type: &str, target_model: &str) -> Bytes {
    let Some(boundary) = extract_boundary(content_type) else {
        return raw.clone();
    };
    let delim = format!("--{boundary}").into_bytes();
    let Some(first_pos) = find_subslice(raw, &delim) else {
        return raw.clone();
    };

    let mut out = Vec::with_capacity(raw.len() + target_model.len() + 64);
    out.extend_from_slice(&raw[..first_pos]);

    let mut pos = first_pos;
    let mut replaced = false;
    while pos + delim.len() <= raw.len() {
        let after_delim = pos + delim.len();
        if raw[after_delim..].starts_with(b"--") {
            if !replaced {
                out.extend_from_slice(&delim);
                out.extend_from_slice(
                    b"\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n",
                );
                out.extend_from_slice(target_model.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(&raw[pos..]);
            return Bytes::from(out);
        }

        let (part_start, delim_nl) = if raw[after_delim..].starts_with(b"\r\n") {
            (after_delim + 2, &b"\r\n"[..])
        } else if raw[after_delim..].starts_with(b"\n") {
            (after_delim + 1, &b"\n"[..])
        } else {
            (after_delim, &b""[..])
        };

        let Some(next_rel) = find_subslice(&raw[part_start..], &delim) else {
            out.extend_from_slice(&raw[pos..]);
            return Bytes::from(out);
        };
        let next_pos = part_start + next_rel;
        let (part_end, trailing_nl) =
            if next_pos >= part_start + 2 && &raw[next_pos - 2..next_pos] == b"\r\n" {
                (next_pos - 2, &b"\r\n"[..])
            } else if next_pos > part_start && &raw[next_pos - 1..next_pos] == b"\n" {
                (next_pos - 1, &b"\n"[..])
            } else {
                (next_pos, &b""[..])
            };

        let part = &raw[part_start..part_end];
        out.extend_from_slice(&delim);
        out.extend_from_slice(delim_nl);
        if let Some((hdrs, _body, sep)) = split_part_headers_body(part) {
            if is_model_part_headers(hdrs) {
                out.extend_from_slice(hdrs);
                out.extend_from_slice(sep);
                out.extend_from_slice(target_model.as_bytes());
                replaced = true;
            } else {
                out.extend_from_slice(part);
            }
        } else {
            out.extend_from_slice(part);
        }
        out.extend_from_slice(trailing_nl);
        pos = next_pos;
    }

    Bytes::from(out)
}

async fn run_with_provider_key_pool<T, F, Fut>(
    state: &AppState,
    snap: &rrouter_core::ConfigSnapshot,
    provider: &rrouter_core::ProviderConfig,
    model: &str,
    mut f: F,
) -> Result<(T, Option<String>, u32), Fault>
where
    F: FnMut(HashMap<String, String>) -> Fut,
    Fut: std::future::Future<Output = Result<T, Fault>>,
{
    const MAX_KEY_TRIES: usize = 8;
    let mut excluded = HashSet::new();
    let mut last_err: Option<Fault> = None;
    let mut attempts: u32 = 0;

    for _ in 0..MAX_KEY_TRIES {
        let (key_id, secret_ref) = match state
            .routing
            .key_pools()
            .pick_key_for_model(snap, provider, model, &excluded)
        {
            PickOutcome::Keyless => (None, None),
            PickOutcome::Picked(pk) => (Some(pk.key_id), Some(pk.secret_ref)),
            PickOutcome::Exhausted => {
                let err = last_err.unwrap_or_else(|| {
                    Fault::provider_status(
                        StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "all API keys for provider `{}` are unavailable",
                            provider.id
                        ),
                    )
                });
                state.routing.record_failure(&provider.id, &err);
                return Err(err);
            }
        };

        let auth = match state
            .credentials
            .resolve_headers_with_ref(provider, secret_ref.as_deref())
            .await
        {
            Ok(h) => h,
            Err(e) => {
                if let Some(ref kid) = key_id {
                    excluded.insert(kid.clone());
                    last_err = Some(e);
                    continue;
                }
                return Err(e);
            }
        };

        attempts = attempts.saturating_add(1);
        match f(auth).await {
            Ok(val) => return Ok((val, key_id, attempts)),
            Err(e) => {
                if let Some(ref kid) = key_id {
                    if e.triggers_cooldown() {
                        state.routing.key_pools().record_rate_limit_for_model(
                            &provider.id,
                            kid,
                            model,
                            e.retry_after,
                        );
                        excluded.insert(kid.clone());
                        last_err = Some(e);
                        continue;
                    }
                    if e.is_provider_misconfigured() {
                        state
                            .routing
                            .key_pools()
                            .record_auth_failure_for_model_async(
                                &state.store,
                                &provider.id,
                                kid,
                                model,
                                e.status.as_u16(),
                                &e.message,
                            )
                            .await;
                        excluded.insert(kid.clone());
                        last_err = Some(e);
                        continue;
                    }
                }
                state.routing.record_failure(&provider.id, &e);
                return Err(e);
            }
        }
    }

    let err = last_err.unwrap_or_else(|| {
        Fault::provider_status(
            StatusCode::TOO_MANY_REQUESTS,
            format!("all API keys for provider `{}` were exhausted", provider.id),
        )
    });
    state.routing.record_failure(&provider.id, &err);
    Err(err)
}

fn owns_job(key: Option<&rrouter_core::KeyProfile>, job: &VideoJobRecord) -> bool {
    match key {
        Some(k) => job.key_name.as_deref() == Some(k.key_id.as_str()),
        None => job.key_name.is_none(),
    }
}

fn attach_budget_warning(resp: &mut Response, warning: Option<&str>) {
    if let Some(w) = warning {
        if let Ok(val) = header::HeaderValue::from_str(w) {
            resp.headers_mut().insert(
                header::HeaderName::from_static("x-rrouter-budget-warning"),
                val,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_media_log(
    state: &AppState,
    request_id: &str,
    key_profile: Option<&rrouter_core::KeyProfile>,
    session_id: Option<String>,
    endpoint: &str,
    route: &str,
    provider_id: &str,
    provider_key_id: Option<&str>,
    model: &str,
    status_code: u16,
    outcome: RequestOutcome,
    attempts: u32,
    latency_ms: u64,
    input_tokens: Option<u64>,
    estimated_cost_usd: Option<f64>,
    error_code: Option<String>,
) {
    let tokens = input_tokens.unwrap_or(0);
    if let Some(pkid) = provider_key_id {
        if tokens > 0 {
            state
                .routing
                .key_pools()
                .record_tokens(provider_id, pkid, tokens);
        }
    }
    state.budget.reconcile_usage(
        request_id,
        key_profile.map(|p| p.key_id.as_str()),
        provider_key_id,
        tokens,
        estimated_cost_usd,
    );
    state.store.record_log(RequestLogEntry {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: Utc::now(),
        key_id: key_profile.map(|p| p.key_id.clone()),
        key_name: key_profile
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "local-dev".into()),
        client_format: ApiFormat::OpenAiChat,
        endpoint: endpoint.to_string(),
        route: route.to_string(),
        provider_id: provider_id.to_string(),
        provider_key_id: provider_key_id.map(str::to_string),
        model: model.to_string(),
        status_code,
        outcome,
        attempts,
        latency_ms,
        ttfb_ms: Some(latency_ms),
        input_tokens,
        output_tokens: None,
        cached_input_tokens: None,
        cache_write_input_tokens: None,
        reasoning_tokens: None,
        estimated_cost_usd,
        vision_adapter_used: false,
        session_id,
        error_code,
    });
}
