#![allow(clippy::unwrap_used)]

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rrouter_core::{
    ApiFormat, BootConfig, KeyProfile, ModelPrice, PickStrategy, ProviderConfig, RouteConfig,
    RouteTarget, VendorPreset,
};
use rrouter_server::{build_router, AppState};
use rrouter_store::{GatewayStore, SecretCipher};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct UpstreamState {
    chat_hits: AtomicUsize,
    last_tool_len: AtomicUsize,
}

async fn mock_models() -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "object": "list",
            "data": [
                { "id": "auto-model-alpha" },
                { "id": "auto-model-beta" }
            ]
        })),
    )
        .into_response()
}

async fn mock_chat(State(st): State<Arc<UpstreamState>>, Json(body): Json<Value>) -> Response {
    st.chat_hits.fetch_add(1, Ordering::SeqCst);
    let model = body.get("model").and_then(Value::as_str).unwrap_or("");

    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        for m in msgs {
            if m.get("role").and_then(Value::as_str) == Some("tool") {
                if let Some(c) = m.get("content").and_then(Value::as_str) {
                    st.last_tool_len.store(c.len(), Ordering::SeqCst);
                }
            }
        }
    }

    if model.contains("fail-503") {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": {"message": "tier unavailable"}})),
        )
            .into_response();
    }

    let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if is_stream {
        let sse = format!(
            "data: {{\"id\":\"cmpl-b5\",\"object\":\"chat.completion.chunk\",\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"reply:{model}\"}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"cmpl-b5\",\"object\":\"chat.completion.chunk\",\"model\":\"{model}\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
        );
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/event-stream")],
            sse,
        )
            .into_response()
    } else {
        (
            StatusCode::OK,
            Json(json!({
                "id": "cmpl-b5",
                "object": "chat.completion",
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": format!("reply:{model}") },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
            })),
        )
            .into_response()
    }
}

async fn mock_transcribe_fail() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"error": {"message": "whisper primary overloaded"}})),
    )
        .into_response()
}

async fn mock_transcribe_ok() -> Response {
    (
        StatusCode::OK,
        Json(json!({"text": "transcribed via fallback", "duration": 12.0})),
    )
        .into_response()
}

async fn spawn_server(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn tier_fallback_autofetch_sticky_transcription_simulator_compression_and_exact_cache() {
    let up_state = Arc::new(UpstreamState::default());
    let main_upstream = spawn_server(
        Router::new()
            .route("/v1/models", get(mock_models))
            .route("/v1/chat/completions", post(mock_chat))
            .route("/v1/audio/transcriptions", post(mock_transcribe_ok))
            .with_state(up_state.clone())
            .layer(DefaultBodyLimit::disable()),
    )
    .await;

    let broken_transcribe_upstream = spawn_server(
        Router::new()
            .route("/v1/audio/transcriptions", post(mock_transcribe_fail))
            .layer(DefaultBodyLimit::disable()),
    )
    .await;

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();

    for (id, url) in [
        ("p_main", main_upstream.clone()),
        ("p_broken_audio", broken_transcribe_upstream),
    ] {
        store
            .upsert_provider(
                ProviderConfig {
                    id: id.into(),
                    name: id.into(),
                    preset: VendorPreset::CustomOpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: url,
                    models: vec![
                        "m-ok".into(),
                        "t1-fail-503".into(),
                        "t2-expensive".into(),
                        "t2-cheap".into(),
                        "t3-free".into(),
                        "sticky-a-fail-503".into(),
                        "sticky-b".into(),
                        "whisper-1".into(),
                        "m-comp".into(),
                        "m-cache".into(),
                    ],
                    ..ProviderConfig::default()
                },
                None,
            )
            .unwrap();
    }

    store
        .upsert_price(ModelPrice {
            provider_id: "p_main".into(),
            model: "t2-expensive".into(),
            input_per_million: 10.0,
            output_per_million: 30.0,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "p_main".into(),
            model: "t2-cheap".into(),
            input_per_million: 0.2,
            output_per_million: 0.4,
            ..ModelPrice::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "tiered".into(),
            pick: PickStrategy::Cheapest,
            tries: 4,
            retry_count: 0,
            targets: vec![
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "t1-fail-503".into(),
                    tier: 1,
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "t2-expensive".into(),
                    tier: 2,
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "t2-cheap".into(),
                    tier: 2,
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "t3-free".into(),
                    tier: 3,
                    ..RouteTarget::default()
                },
            ],
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "sticky".into(),
            sticky_session: true,
            sticky_ttl_secs: 600,
            tries: 2,
            retry_count: 0,
            targets: vec![
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "sticky-a-fail-503".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "sticky-b".into(),
                    ..RouteTarget::default()
                },
            ],
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "whisper-ha".into(),
            tries: 2,
            retry_count: 0,
            targets: vec![
                RouteTarget {
                    provider_id: "p_broken_audio".into(),
                    model: "whisper-1".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_main".into(),
                    model: "whisper-1".into(),
                    ..RouteTarget::default()
                },
            ],
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "compressed-route".into(),
            compress_tool_output: Some(true),
            targets: vec![RouteTarget {
                provider_id: "p_main".into(),
                model: "m-comp".into(),
                ..RouteTarget::default()
            }],
            ..RouteConfig::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "cached-route".into(),
            exact_cache_ttl_secs: Some(120),
            targets: vec![RouteTarget {
                provider_id: "p_main".into(),
                model: "m-cache".into(),
                ..RouteTarget::default()
            }],
            ..RouteConfig::default()
        })
        .unwrap();

    let key_a = store
        .create_client_key(KeyProfile {
            name: "client-a".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let key_b = store
        .create_client_key(KeyProfile {
            name: "client-b".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    let tier_res: Value = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .json(&json!({"model": "tiered", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        tier_res["choices"][0]["message"]["content"],
        "reply:t2-cheap"
    );

    let login = http
        .post(format!("{gw_url}/admin/api/login"))
        .json(&json!({"username": "admin", "password": "rrouter-admin"}))
        .send()
        .await
        .unwrap();
    let cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let csrf = login.json::<Value>().await.unwrap()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();

    let hc_resp: Value = http
        .post(format!("{gw_url}/admin/api/providers/p_main/health-check"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(hc_resp["healthy"], true);

    let fetched_models: Value = http
        .post(format!("{gw_url}/admin/api/providers/p_main/fetch-models"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({"persist": true}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        fetched_models["models"],
        json!(["auto-model-alpha", "auto-model-beta"])
    );
    assert!(store
        .list_providers()
        .into_iter()
        .find(|p| p.id == "p_main")
        .unwrap()
        .models
        .contains(&"auto-model-alpha".to_string()));

    let sim: Value = http
        .post(format!("{gw_url}/admin/api/routes/simulate"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({"model": "tiered", "has_images": false}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(sim["matched_route"], "tiered");
    assert_eq!(sim["candidates"][0]["model"], "t1-fail-503");
    assert_eq!(sim["candidates"][1]["model"], "t2-cheap");
    assert_eq!(sim["candidates"][2]["model"], "t2-expensive");
    assert_eq!(sim["candidates"][3]["model"], "t3-free");

    let hits_before_sticky = up_state.chat_hits.load(Ordering::SeqCst);
    let s1 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .header("x-session-id", "sess-99")
        .json(&json!({"model": "sticky", "messages": [{"role": "user", "content": "turn 1"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(s1.status(), 200);
    assert_eq!(
        s1.headers()
            .get("x-rrouter-sticky-target")
            .unwrap()
            .to_str()
            .unwrap(),
        "p_main/sticky-b"
    );

    assert_eq!(
        up_state.chat_hits.load(Ordering::SeqCst) - hits_before_sticky,
        2
    );

    let s2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .header("x-session-id", "sess-99")
        .json(&json!({"model": "sticky", "messages": [{"role": "user", "content": "turn 2"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(s2.status(), 200);

    assert_eq!(
        up_state.chat_hits.load(Ordering::SeqCst) - hits_before_sticky,
        3
    );

    let multipart_body = "--boundary123\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF0000WAVE\r\n--boundary123--\r\n";
    let tr_resp = http
        .post(format!("{gw_url}/v1/audio/transcriptions?model=whisper-ha"))
        .bearer_auth(&key_a)
        .header(
            header::CONTENT_TYPE,
            "multipart/form-data; boundary=boundary123",
        )
        .body(multipart_body)
        .send()
        .await
        .unwrap();
    assert_eq!(tr_resp.status(), 200);
    let tr_json: Value = tr_resp.json().await.unwrap();
    assert_eq!(tr_json["text"], "transcribed via fallback");

    let huge_tool = format!(
        "\x1b[31mERR\x1b[0m\n{}",
        "duplicate log line\n".repeat(1500)
    );
    let raw_len = huge_tool.len();
    let msg_payload = json!([
        {"role": "user", "content": "run check"},
        {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "sh", "arguments": "{}"}}]},
        {"role": "tool", "tool_call_id": "c1", "content": huge_tool}
    ]);

    let uncomp = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .json(&json!({"model": "p_main/m-ok", "messages": msg_payload}))
        .send()
        .await
        .unwrap();
    assert_eq!(uncomp.status(), 200);
    assert!(uncomp.headers().get("x-rrouter-compressed-chars").is_none());
    assert_eq!(up_state.last_tool_len.load(Ordering::SeqCst), raw_len);

    let comp = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .json(&json!({"model": "compressed-route", "messages": msg_payload}))
        .send()
        .await
        .unwrap();
    assert_eq!(comp.status(), 200);
    assert!(comp.headers().get("x-rrouter-compressed-chars").is_some());
    assert!(up_state.last_tool_len.load(Ordering::SeqCst) < 500);

    let cache_prompt =
        json!({"model": "cached-route", "messages": [{"role": "user", "content": "2+2?"}]});
    let c1 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .json(&cache_prompt)
        .send()
        .await
        .unwrap();
    assert_eq!(c1.status(), 200);
    assert_eq!(c1.headers().get("x-rrouter-cache").unwrap(), "MISS");
    tokio::time::sleep(Duration::from_millis(40)).await;
    let hits_after_miss = up_state.chat_hits.load(Ordering::SeqCst);

    let c2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .json(&cache_prompt)
        .send()
        .await
        .unwrap();
    assert_eq!(c2.status(), 200);
    assert_eq!(c2.headers().get("x-rrouter-cache").unwrap(), "HIT");
    assert_eq!(up_state.chat_hits.load(Ordering::SeqCst), hits_after_miss);

    let c2_stream = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_a)
        .json(&json!({"model": "cached-route", "stream": true, "messages": [{"role": "user", "content": "2+2?"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(c2_stream.status(), 200);
    assert_eq!(c2_stream.headers().get("x-rrouter-cache").unwrap(), "HIT");
    assert!(c2_stream.text().await.unwrap().contains("reply:m-cache"));
    assert_eq!(up_state.chat_hits.load(Ordering::SeqCst), hits_after_miss);

    let c_other = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_b)
        .json(&cache_prompt)
        .send()
        .await
        .unwrap();
    assert_eq!(c_other.status(), 200);
    assert_eq!(c_other.headers().get("x-rrouter-cache").unwrap(), "MISS");
}
