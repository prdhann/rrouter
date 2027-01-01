#![allow(clippy::unwrap_used)]

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rrouter_core::{
    ApiFormat, BootConfig, KeyProfile, PickStrategy, ProviderConfig, RouteConfig, RouteTarget,
    VendorPreset, VisionAdapterConfig,
};
use rrouter_server::{build_router, AppState};
use rrouter_store::{GatewayStore, SecretCipher};
use serde_json::{json, Value};

async fn mock_models_handler(headers: HeaderMap) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth.contains("401") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "invalid api key"}})),
        )
            .into_response();
    }
    if auth.contains("429") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "60")],
            Json(json!({"error": {"message": "rate limit reached"}})),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({"object": "list", "data": [{"id": "gpt-mock"}]})),
    )
        .into_response()
}

async fn mock_chat_handler(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    if auth.contains("401") {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": {"message": "key revoked by upstream"}})),
        )
            .into_response();
    }
    if auth.contains("429") {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "60")],
            Json(json!({"error": {"message": "key quota exceeded"}})),
        )
            .into_response();
    }

    let tag = if auth.contains("ok1") {
        "served-by-ok1"
    } else if auth.contains("ok2") {
        "served-by-ok2"
    } else if auth.contains("backup") {
        "served-by-backup"
    } else {
        "served-by-unknown"
    };

    let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);
    if is_stream {
        let sse = format!(
            "data: {{\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-mock\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{tag}\"}},\"finish_reason\":null}}]}}\n\ndata: {{\"id\":\"cmpl-1\",\"object\":\"chat.completion.chunk\",\"model\":\"gpt-mock\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}}}\n\ndata: [DONE]\n\n"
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
                "id": "cmpl-1",
                "object": "chat.completion",
                "model": "gpt-mock",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": tag },
                    "finish_reason": "stop"
                }],
                "usage": { "prompt_tokens": 5, "completion_tokens": 3, "total_tokens": 8 }
            })),
        )
            .into_response()
    }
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
async fn multikey_e2e_preview_import_failover_rotation_and_provider_fallback() {
    let upstream_url = spawn_server(
        Router::new()
            .route("/v1/models", get(mock_models_handler))
            .route("/v1/chat/completions", post(mock_chat_handler))
            .layer(DefaultBodyLimit::disable()),
    )
    .await;

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("e2e-multikey")).unwrap();

    for pid in ["primary", "backup"] {
        store
            .upsert_provider(
                ProviderConfig {
                    id: pid.into(),
                    name: pid.into(),
                    preset: VendorPreset::CustomOpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: upstream_url.clone(),
                    models: vec!["gpt-mock".into()],
                    ..ProviderConfig::default()
                },
                None,
            )
            .unwrap();
    }

    store
        .upsert_route(RouteConfig {
            name: "smart".into(),
            description: "Primary multi-key then backup".into(),
            targets: vec![
                RouteTarget {
                    provider_id: "primary".into(),
                    model: "gpt-mock".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "backup".into(),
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

    let client_key = store
        .create_client_key(KeyProfile {
            name: "e2e-client".into(),
            default_route: Some("smart".into()),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    let login_resp = http
        .post(format!("{gw_url}/admin/api/login"))
        .json(&json!({"username": "admin", "password": "rrouter-admin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(login_resp.status(), 200);
    let cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let login_json: Value = login_resp.json().await.unwrap();
    let csrf = login_json["csrf_token"].as_str().unwrap().to_string();

    let raw_bulk = "\
# Primary pool
bad-auth, sk-primary-401-aaaa
rate-lim, sk-primary-429-bbbb
good-1, sk-primary-ok1-1111
good-2, sk-primary-ok2-2222
sk-primary-ok1-1111
invalid key with spaces
";
    let prev_resp = http
        .post(format!("{gw_url}/admin/api/providers/primary/keys/preview"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({ "input": raw_bulk }))
        .send()
        .await
        .unwrap();
    assert_eq!(prev_resp.status(), 200);
    let prev_text = prev_resp.text().await.unwrap();
    assert!(!prev_text.contains("sk-primary-"));
    let prev_json: Value = serde_json::from_str(&prev_text).unwrap();
    assert_eq!(prev_json["valid"].as_array().unwrap().len(), 4);
    assert_eq!(prev_json["duplicate_lines"], json!([6]));
    assert_eq!(prev_json["invalid_lines"], json!([7]));

    let imp_resp = http
        .post(format!("{gw_url}/admin/api/providers/primary/keys/import"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({ "input": raw_bulk, "priority": 0, "weight": 1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(imp_resp.status(), 200);
    let imp_text = imp_resp.text().await.unwrap();
    assert!(!imp_text.contains("sk-primary-"));
    assert!(!imp_text.contains("enc:"));

    let _ = http
        .post(format!("{gw_url}/admin/api/providers/backup/keys/import"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({ "input": "backup-1, sk-backup-key-9999" }))
        .send()
        .await
        .unwrap();

    let test_resp = http
        .post(format!("{gw_url}/admin/api/providers/primary/keys/test"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(test_resp.status(), 200);
    let test_results: Vec<Value> = test_resp.json().await.unwrap();
    assert_eq!(test_results.len(), 4);
    assert_eq!(test_results[0]["status_code"], 401);
    assert_eq!(test_results[1]["status_code"], 429);
    assert_eq!(test_results[2]["ok"], true);
    assert_eq!(test_results[3]["ok"], true);

    let chat1 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({
            "model": "smart",
            "stream": false,
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat1.status(), 200);
    let chat1_json: Value = chat1.json().await.unwrap();
    assert_eq!(
        chat1_json["choices"][0]["message"]["content"],
        "served-by-ok1"
    );

    let list_resp = http
        .get(format!("{gw_url}/admin/api/providers/primary/keys"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    let list_text = list_resp.text().await.unwrap();
    assert!(!list_text.contains("sk-primary-"));
    assert!(!list_text.contains("enc:"));
    let listed: Vec<Value> = serde_json::from_str(&list_text).unwrap();
    assert_eq!(listed[0]["status"], "disabled");
    assert!(listed[0]["disable_reason"]
        .as_str()
        .unwrap()
        .contains("401"));
    assert_eq!(listed[1]["in_cooldown"], true);
    assert_eq!(listed[1]["effective_status"], "cooldown");

    let chat2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({
            "model": "smart",
            "stream": true,
            "messages": [{"role": "user", "content": "hello stream"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat2.status(), 200);
    let stream_body = chat2.text().await.unwrap();
    assert!(stream_body.contains("served-by-ok2"), "{stream_body}");

    let good_ids: Vec<String> = listed[2..4]
        .iter()
        .map(|v| v["id"].as_str().unwrap().to_string())
        .collect();
    let bulk_resp = http
        .post(format!("{gw_url}/admin/api/providers/primary/keys/bulk"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "key_ids": good_ids,
            "action": "disable",
            "reason": "maintenance"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bulk_resp.status(), 200);

    let chat3 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({
            "model": "smart",
            "stream": false,
            "messages": [{"role": "user", "content": "fallback now"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat3.status(), 200);
    let chat3_json: Value = chat3.json().await.unwrap();
    assert_eq!(
        chat3_json["choices"][0]["message"]["content"],
        "served-by-backup"
    );
}

#[tokio::test]
async fn stress_500_keys_parallel_requests_with_429_and_401_and_per_model_cooldown() {
    let upstream_url = spawn_server(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(
                    |headers: HeaderMap, Json(body): Json<Value>| async move {
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        let model = body.get("model").and_then(Value::as_str).unwrap_or("");

                        if auth.contains("-m429-") && model == "model-a" {
                            return (
                                StatusCode::TOO_MANY_REQUESTS,
                                [(header::RETRY_AFTER, "60")],
                                Json(json!({"error": {"message": "model-a rate limited"}})),
                            )
                                .into_response();
                        }
                        if auth.contains("-dead401-") {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({"error": {"message": "revoked key"}})),
                            )
                                .into_response();
                        }

                        (
                            StatusCode::OK,
                            Json(json!({
                                "id": "cmpl-stress",
                                "object": "chat.completion",
                                "model": model,
                                "choices": [{
                                    "index": 0,
                                    "message": { "role": "assistant", "content": "ok" },
                                    "finish_reason": "stop"
                                }],
                                "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
                            })),
                        )
                            .into_response()
                    },
                ),
            )
            .layer(DefaultBodyLimit::disable()),
    )
    .await;

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        max_global_concurrency: 512,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("stress-500")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "massive".into(),
                name: "Massive 500-Key Pool".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                rotation: rrouter_core::Rotation::LeastUsed,
                models: vec!["model-a".into(), "model-b".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();

    let mut bulk = String::new();
    for i in 0..500 {
        if i % 50 == 3 {
            bulk.push_str(&format!("k-{i}, sk-stress-dead401-key-{i:04}\n"));
        } else if i % 25 == 0 {
            bulk.push_str(&format!("k-{i}, sk-stress-m429-key-{i:04}\n"));
        } else {
            bulk.push_str(&format!("k-{i}, sk-stress-healthy-key-{i:04}\n"));
        }
    }
    let imported = store
        .import_bulk_provider_keys(
            "massive",
            &bulk,
            rrouter_store::BulkKeyImportOptions::default(),
        )
        .unwrap();
    assert_eq!(imported.imported, 500);

    let client_key = store
        .create_client_key(KeyProfile {
            name: "stress-runner".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    let mut handles = Vec::with_capacity(120);
    for n in 0..120 {
        let client = http.clone();
        let url = format!("{gw_url}/v1/chat/completions");
        let ck = client_key.clone();
        handles.push(tokio::spawn(async move {
            let resp = client
                .post(url)
                .bearer_auth(ck)
                .json(&json!({
                    "model": "massive/model-a",
                    "messages": [{"role": "user", "content": format!("parallel-{n}")}]
                }))
                .send()
                .await
                .unwrap();
            resp.status().as_u16()
        }));
    }

    for h in handles {
        let code = h.await.unwrap();
        assert_eq!(
            code, 200,
            "parallel request failed despite 470 healthy keys in pool"
        );
    }

    store
        .upsert_provider(
            ProviderConfig {
                id: "scoped".into(),
                name: "Scoped Model Cooldown".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: store.list_providers()[0].base_url.clone(),
                models: vec!["model-a".into(), "model-b".into()],
                ..ProviderConfig::default()
            },
            Some("sk-stress-m429-single-9999"),
        )
        .unwrap();

    let r_a = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({
            "model": "scoped/model-a",
            "messages": [{"role": "user", "content": "trigger 429 on model-a"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_a.status(), 429);

    let r_b = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({
            "model": "scoped/model-b",
            "messages": [{"role": "user", "content": "model-b still available"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_b.status(), 200);
}
