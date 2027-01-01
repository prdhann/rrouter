#![allow(clippy::unwrap_used)]

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use bytes::Bytes;
use rrouter_core::{
    ApiFormat, BootConfig, KeyProfile, ModelFlags, ModelPrice, PickStrategy, ProviderConfig,
    RouteConfig, RouteTarget, TimeoutPolicy, VendorPreset, VisionAdapterConfig, VisionMode,
};
use rrouter_server::auth::enforce_public_bind_policy;
use rrouter_server::{build_router, AppState};
use rrouter_store::{GatewayStore, SecretCipher};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct MockCounters {
    vision_calls: AtomicUsize,
    primary_calls: AtomicUsize,
    secondary_calls: AtomicUsize,
}

async fn spawn_mock_upstream(counters: Arc<MockCounters>) -> String {
    let app = Router::new()

        .route(
            "/v1/chat/completions",
            post(|State(c): State<Arc<MockCounters>>, Json(body): Json<Value>| async move {
                let model = body.get("model").and_then(Value::as_str).unwrap_or("");
                let stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);

                match model {
                    "fail-429" => {
                        c.primary_calls.fetch_add(1, Ordering::SeqCst);
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::RETRY_AFTER, "2")],
                            Json(json!({ "error": { "message": "rate limited" } })),
                        )
                            .into_response();
                    }
                    "fail-500" => {
                        c.primary_calls.fetch_add(1, Ordering::SeqCst);
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "error": { "message": "upstream boom" } })),
                        )
                            .into_response();
                    }
                    "fail-400" => {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({ "error": { "message": "invalid prompt" } })),
                        )
                            .into_response();
                    }
                    "slow-primary" => {
                        c.primary_calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                    "fast-secondary" => {
                        c.secondary_calls.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    "vision-ok" => {
                        c.vision_calls.fetch_add(1, Ordering::SeqCst);
                        return Json(json!({
                            "id": "chatcmpl-vis",
                            "object": "chat.completion",
                            "model": "vision-ok",
                            "choices": [{
                                "index": 0,
                                "message": { "role": "assistant", "content": "Screenshot showing Rust compiler error E0505." },
                                "finish_reason": "stop"
                            }],
                            "usage": { "prompt_tokens": 50, "completion_tokens": 12 }
                        }))
                        .into_response();
                    }
                    "vision-fail" => {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({ "error": { "message": "vision quota exceeded" } })),
                        )
                            .into_response();
                    }
                    _ => {}
                }

                let last_user = body
                    .get("messages")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.last())
                    .and_then(|m| m.get("content"))
                    .map(|v| v.to_string())
                    .unwrap_or_default();

                if stream {
                    let midstream_fail = model == "midstream-drop";
                    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(8);
                    let model_owned = model.to_string();
                    tokio::spawn(async move {
                        let c1 = format!(
                            "data: {}\n\n",
                            json!({
                                "id": "chatcmpl-s1",
                                "model": model_owned,
                                "choices": [{ "index": 0, "delta": { "role": "assistant", "content": "Hello " }, "finish_reason": null }]
                            })
                        );
                        let _ = tx.send(Ok(Bytes::from(c1))).await;
                        if midstream_fail {
                            let _ = tx
                                .send(Err(std::io::Error::new(
                                    std::io::ErrorKind::ConnectionReset,
                                    "upstream reset",
                                )))
                                .await;
                            return;
                        }
                        let c2 = format!(
                            "data: {}\n\n",
                            json!({
                                "id": "chatcmpl-s1",
                                "model": model_owned,
                                "choices": [{ "index": 0, "delta": { "content": "stream!" }, "finish_reason": "stop" }]
                            })
                        );
                        let _ = tx.send(Ok(Bytes::from(c2))).await;
                        let c3 = format!(
                            "data: {}\n\ndata: [DONE]\n\n",
                            json!({
                                "id": "chatcmpl-s1",
                                "model": model_owned,
                                "choices": [],
                                "usage": { "prompt_tokens": 10, "completion_tokens": 5 }
                            })
                        );
                        let _ = tx.send(Ok(Bytes::from(c3))).await;
                    });
                    let mut resp = Response::new(Body::from_stream(
                        tokio_stream::wrappers::ReceiverStream::new(rx),
                    ));
                    resp.headers_mut().insert(
                        header::CONTENT_TYPE,
                        header::HeaderValue::from_static("text/event-stream"),
                    );
                    return resp;
                }

                Json(json!({
                    "id": "chatcmpl-ok",
                    "object": "chat.completion",
                    "model": model,
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": format!("served_by={model}|echo={last_user}")
                        },
                        "finish_reason": "stop"
                    }],
                    "usage": { "prompt_tokens": 100, "completion_tokens": 50 }
                }))
                .into_response()
            }),
        )

        .route(
            "/v1/embeddings",
            post(|| async {
                Json(json!({
                    "object": "list",
                    "model": "text-embedding-3-small",
                    "data": [{ "object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3] }],
                    "usage": { "prompt_tokens": 8, "total_tokens": 8 }
                }))
            }),
        )
        .route(
            "/v1/images/generations",
            post(|| async {
                Json(json!({
                    "created": 123456,
                    "data": [{ "url": "https://example.invalid/img.png" }]
                }))
            }),
        )
        .route(
            "/v1/audio/speech",
            post(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "audio/mpeg")],
                    Bytes::from_static(b"ID3MOCKMP3DATA"),
                )
            }),
        )
        .route(
            "/v1/audio/transcriptions",
            post(|body: Bytes| async move {
                Json(json!({
                    "text": format!("transcribed {} bytes", body.len())
                }))
            }),
        )
        .route(
            "/v1/videos",
            post(|| async { Json(json!({ "id": "up_vid_99", "status": "queued" })) }),
        )
        .route(
            "/v1/videos/up_vid_99",
            get(|| async { Json(json!({ "id": "up_vid_99", "status": "completed" })) }),
        )
        .route(
            "/v1/videos/up_vid_99/content",
            get(|| async {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "video/mp4")],
                    Bytes::from_static(b"MOCKMP4BYTES"),
                )
            }),
        )
        .with_state(counters);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn spawn_gateway(store: Arc<GatewayStore>, boot: BootConfig) -> String {
    let state = AppState::new(boot, store, vec![]).unwrap();
    let app = build_router(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn e2e_universal_formats_fallback_hedging_vision_multimodal_and_admin() {
    let counters = Arc::new(MockCounters::default());
    let upstream_url = spawn_mock_upstream(counters.clone()).await;

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        responses_state_enabled: true,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("test-master")).unwrap();

    let public_boot = BootConfig {
        bind: "0.0.0.0:8080".into(),
        ..boot.clone()
    };
    assert!(enforce_public_bind_policy(&public_boot, &store).is_ok());
    let unauth_public = rrouter_server::auth::authenticate_client(
        &public_boot,
        &store,
        &axum::http::HeaderMap::new(),
        None,
    );
    assert!(
        unauth_public.is_err(),
        "public bind with 0 keys must still fail-closed on /v1/* requests"
    );

    store
        .upsert_provider(
            ProviderConfig {
                id: "mock".into(),
                name: "Mock OpenAI".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url.clone(),
                extra_headers: HashMap::new(),
                timeouts: TimeoutPolicy::default(),
                models: vec![
                    "gpt-mock".into(),
                    "whisper-1".into(),
                    "fail-429".into(),
                    "slow-primary".into(),
                    "fast-secondary".into(),
                    "vision-ok".into(),
                    "vision-fail".into(),
                ],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "mock".into(),
            model: "gpt-mock".into(),
            input_per_million: 1.0,
            output_per_million: 2.0,
            ..ModelPrice::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "fallback-route".into(),
            description: "Tests 429 fallback".into(),
            targets: vec![
                RouteTarget {
                    provider_id: "mock".into(),
                    model: "fail-429".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "mock".into(),
                    model: "gpt-mock".into(),
                    ..RouteTarget::default()
                },
            ],
            pick: PickStrategy::Ordered,
            tries: 2,
            retry_count: 0,
            retry_backoff_ms: 10,
            vision_adapter: VisionAdapterConfig::default(),
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "hedge-route".into(),
            description: "Tests hedging".into(),
            targets: vec![
                RouteTarget {
                    provider_id: "mock".into(),
                    model: "slow-primary".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "mock".into(),
                    model: "fast-secondary".into(),
                    ..RouteTarget::default()
                },
            ],
            pick: PickStrategy::Ordered,
            tries: 2,
            retry_count: 0,
            retry_backoff_ms: 10,
            hedge_delay_ms: Some(80),
            vision_adapter: VisionAdapterConfig::default(),
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "vision-adapted".into(),
            description: "Non-vision target with vision adapter".into(),
            targets: vec![RouteTarget {
                provider_id: "mock".into(),
                model: "gpt-mock".into(),
                ..RouteTarget::default()
            }],
            pick: PickStrategy::Ordered,
            tries: 1,
            retry_count: 0,
            retry_backoff_ms: 10,
            vision_adapter: VisionAdapterConfig {
                enabled: true,
                mode: VisionMode::Ocr,
                vision_targets: vec![RouteTarget {
                    provider_id: "mock".into(),
                    model: "vision-ok".into(),
                    ..RouteTarget::default()
                }],
                custom_prompt: None,
                cache_ttl_secs: 600,
            },
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "vision-broken".into(),
            description: "Broken vision adapter".into(),
            targets: vec![RouteTarget {
                provider_id: "mock".into(),
                model: "gpt-mock".into(),
                ..RouteTarget::default()
            }],
            pick: PickStrategy::Ordered,
            tries: 1,
            retry_count: 0,
            retry_backoff_ms: 10,
            vision_adapter: VisionAdapterConfig {
                enabled: true,
                mode: VisionMode::Describe,
                vision_targets: vec![RouteTarget {
                    provider_id: "mock".into(),
                    model: "vision-fail".into(),
                    ..RouteTarget::default()
                }],
                custom_prompt: None,
                cache_ttl_secs: 600,
            },
            ..RouteConfig::default()
        })
        .unwrap();

    let key = store
        .create_client_key(KeyProfile {
            name: "e2e-agent".into(),
            default_route: Some("fallback-route".into()),
            ..KeyProfile::default()
        })
        .unwrap();
    assert!(enforce_public_bind_policy(&public_boot, &store).is_ok());

    let gw = spawn_gateway(store.clone(), boot).await;
    let client = reqwest::Client::new();

    let hz: Value = client
        .get(format!("{gw}/healthz"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hz["status"], "ok");
    let unauth = client
        .post(format!("{gw}/v1/chat/completions"))
        .json(
            &json!({ "model": "mock/gpt-mock", "messages": [{ "role": "user", "content": "hi" }] }),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    let fb: Value = client
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(&key.raw_key)
        .header("x-session-id", "task-e2e-1")
        .json(&json!({ "model": "fallback-route", "messages": [{ "role": "user", "content": "hello" }] }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(fb["choices"][0]["message"]["content"]
        .as_str()
        .unwrap()
        .contains("served_by=gpt-mock"));

    let anth_stream = client
        .post(format!("{gw}/v1/messages"))
        .header("x-api-key", &key.raw_key)
        .json(&json!({
            "model": "mock/gpt-mock",
            "max_tokens": 128,
            "stream": true,
            "messages": [{ "role": "user", "content": "stream me" }]
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(anth_stream.contains("event: message_start"));
    assert!(anth_stream.contains("Hello "));
    assert!(anth_stream.contains("stream!"));
    assert!(anth_stream.contains("event: message_stop"));

    let gem_direct: Value = client
        .post(format!("{gw}/v1beta/models/mock/gpt-mock:generateContent"))
        .header("x-goog-api-key", &key.raw_key)
        .json(&json!({
            "contents": [{ "role": "user", "parts": [{ "text": "hello direct gemini" }] }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(gem_direct["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .unwrap()
        .contains("hello direct gemini"));

    let gem2: Value = client
        .post(format!("{gw}/v1beta/models/fallback-route:generateContent"))
        .header("x-goog-api-key", &key.raw_key)
        .json(&json!({
            "contents": [{ "role": "user", "parts": [{ "text": "hello gemini" }] }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(gem2["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .unwrap()
        .contains("hello gemini"));

    let r1: Value = client
        .post(format!("{gw}/v1/responses"))
        .bearer_auth(&key.raw_key)
        .json(&json!({ "model": "mock/gpt-mock", "input": "remember alpha" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let r1_id = r1["id"].as_str().unwrap();
    let r2: Value = client
        .post(format!("{gw}/v1/responses"))
        .bearer_auth(&key.raw_key)
        .json(&json!({
            "model": "mock/gpt-mock",
            "previous_response_id": r1_id,
            "input": "turn two"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(r2["output_text"].as_str().unwrap().contains("turn two"));

    let hedge_t0 = std::time::Instant::now();
    let hedge_resp: Value = client
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(&key.raw_key)
        .json(
            &json!({ "model": "hedge-route", "messages": [{ "role": "user", "content": "race" }] }),
        )
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(hedge_t0.elapsed() < Duration::from_millis(450));
    assert!(hedge_resp["choices"][0]["message"]["content"]
        .as_str()
        .unwrap()
        .contains("served_by=fast-secondary"));

    let img_payload = json!({
        "model": "vision-adapted",
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": "what error is this?" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo=" } }
            ]
        }]
    });
    let vis1: Value = client
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(&key.raw_key)
        .json(&img_payload)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(vis1["choices"][0]["message"]["content"]
        .as_str()
        .unwrap()
        .contains("Rust compiler error E0505"));
    assert_eq!(counters.vision_calls.load(Ordering::SeqCst), 1);

    let _vis2: Value = client
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(&key.raw_key)
        .json(&img_payload)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(counters.vision_calls.load(Ordering::SeqCst), 1);

    let vis_err = client
        .post(format!("{gw}/v1/chat/completions"))
        .bearer_auth(&key.raw_key)
        .json(&json!({
            "model": "vision-broken",
            "messages": [{
                "role": "user",
                "content": [{ "type": "image_url", "image_url": { "url": "data:image/png;base64,NEWIMG==" } }]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(vis_err.status(), StatusCode::BAD_GATEWAY);

    let emb: Value = client
        .post(format!("{gw}/v1/embeddings"))
        .bearer_auth(&key.raw_key)
        .json(&json!({ "model": "mock/gpt-mock", "input": "rust gateway" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(emb["data"][0]["embedding"][0], 0.1);

    let img_gen: Value = client
        .post(format!("{gw}/v1/images/generations"))
        .bearer_auth(&key.raw_key)
        .json(&json!({ "model": "mock/gpt-mock", "prompt": "a ferris crab" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(img_gen["data"][0]["url"], "https://example.invalid/img.png");

    let speech_bytes = client
        .post(format!("{gw}/v1/audio/speech"))
        .bearer_auth(&key.raw_key)
        .json(&json!({ "model": "mock/gpt-mock", "input": "hello", "voice": "alloy" }))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&speech_bytes[..], b"ID3MOCKMP3DATA");

    let trans: Value = client
        .post(format!("{gw}/v1/audio/transcriptions?model=mock/whisper-1"))
        .bearer_auth(&key.raw_key)
        .header("content-type", "multipart/form-data; boundary=XYZ")
        .body("RAW_AUDIO_STREAM_PAYLOAD")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(trans["text"]
        .as_str()
        .unwrap()
        .contains("transcribed 24 bytes"));

    let vid_create: Value = client
        .post(format!("{gw}/v1/videos"))
        .bearer_auth(&key.raw_key)
        .json(&json!({ "model": "mock/gpt-mock", "prompt": "ocean waves" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let vid_id = vid_create["id"].as_str().unwrap();
    let vid_st: Value = client
        .get(format!("{gw}/v1/videos/{vid_id}"))
        .bearer_auth(&key.raw_key)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(vid_st["status"], "completed");
    let vid_bytes = client
        .get(format!("{gw}/v1/videos/{vid_id}/content"))
        .bearer_auth(&key.raw_key)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&vid_bytes[..], b"MOCKMP4BYTES");

    let login_resp = client
        .post(format!("{gw}/admin/api/login"))
        .json(&json!({ "username": "admin", "password": "rrouter-admin" }))
        .send()
        .await
        .unwrap();
    let session_cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let login: Value = login_resp.json().await.unwrap();
    let csrf = login["csrf_token"].as_str().unwrap().to_string();

    let no_csrf = client
        .post(format!("{gw}/admin/api/model-flags"))
        .header(header::COOKIE, &session_cookie)
        .json(&ModelFlags {
            provider_id: "mock".into(),
            model: "vision-ok".into(),
            supports_vision: true,
            supports_tools: false,
            supports_reasoning: false,
            free_tier_data_policy: true,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

    let with_csrf = client
        .post(format!("{gw}/admin/api/model-flags"))
        .header(header::COOKIE, &session_cookie)
        .header("x-csrf-token", &csrf)
        .json(&ModelFlags {
            provider_id: "mock".into(),
            model: "vision-ok".into(),
            supports_vision: true,
            supports_tools: false,
            supports_reasoning: false,
            free_tier_data_policy: true,
        })
        .send()
        .await
        .unwrap();
    assert_eq!(with_csrf.status(), StatusCode::OK);

    let admin_routes: Value = client
        .get(format!("{gw}/admin/api/routes"))
        .header(header::COOKIE, &session_cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let vis_route = admin_routes
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["route"]["name"] == "vision-adapted")
        .unwrap();
    assert!(!vis_route["vision_warnings"].as_array().unwrap().is_empty());
}
