#![allow(clippy::unwrap_used)]

use axum::extract::DefaultBodyLimit;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use rrouter_core::{
    ApiFormat, BootConfig, KeyProfile, ModelPrice, PickStrategy, ProviderConfig, RouteConfig,
    RouteTarget, VendorPreset, VisionAdapterConfig,
};
use rrouter_server::{build_router, AppState};
use rrouter_store::{BulkKeyImportOptions, GatewayStore, SecretCipher};
use serde_json::{json, Value};
use std::time::Duration;

async fn mock_chat(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let model = body.get("model").and_then(Value::as_str).unwrap_or("");

    if model == "slow-hedge" {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let tag = if auth.contains("k1") {
        "via-k1"
    } else if auth.contains("k2") {
        "via-k2"
    } else {
        "via-keyless"
    };

    (
        StatusCode::OK,
        Json(json!({
            "id": "cmpl-b4",
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": tag },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 500,
                "completion_tokens": 500,
                "total_tokens": 1000
            }
        })),
    )
        .into_response()
}

async fn mock_images(Json(_body): Json<Value>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "created": 1700000000,
            "data": [{ "url": "https://example.com/img1.png" }, { "url": "https://example.com/img2.png" }]
        })),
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
async fn budget_80_warning_100_stop_expiry_tpm_bulk_keys_provider_quota_and_media_hedge_cost() {
    let upstream_url = spawn_server(
        Router::new()
            .route("/v1/chat/completions", post(mock_chat))
            .route("/v1/images/generations", post(mock_images))
            .layer(DefaultBodyLimit::disable()),
    )
    .await;

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("b4-master")).unwrap();

    store
        .upsert_provider(
            ProviderConfig {
                id: "openai".into(),
                name: "OpenAI Mock".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url.clone(),
                rotation: rrouter_core::Rotation::FillFirst,
                models: vec![
                    "gpt-4o".into(),
                    "slow-hedge".into(),
                    "fast-hedge".into(),
                    "dall-e-3".into(),
                ],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();

    store
        .import_bulk_provider_keys(
            "openai",
            "k1, sk-quota-k1-1111\nk2, sk-quota-k2-2222\n",
            BulkKeyImportOptions {
                priority: 0,
                weight: 1,
                rpm_limit: 0,
                tpm_limit: 0,
                quota_limit_usd: Some(0.90),
            },
        )
        .unwrap();

    for m in ["gpt-4o", "slow-hedge", "fast-hedge"] {
        store
            .upsert_price(ModelPrice {
                provider_id: "openai".into(),
                model: m.into(),
                input_per_million: 1000.0,
                output_per_million: 1000.0,
                ..ModelPrice::default()
            })
            .unwrap();
    }
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "dall-e-3".into(),
            image_per_unit: 0.04,
            ..ModelPrice::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "hedged".into(),
            description: "Hedge cost check".into(),
            targets: vec![
                RouteTarget {
                    provider_id: "openai".into(),
                    model: "slow-hedge".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "openai".into(),
                    model: "fast-hedge".into(),
                    ..RouteTarget::default()
                },
            ],
            pick: PickStrategy::Ordered,
            tries: 2,
            retry_count: 0,
            retry_backoff_ms: 10,
            hedge_delay_ms: Some(30),
            vision_adapter: VisionAdapterConfig::default(),
            ..RouteConfig::default()
        })
        .unwrap();

    let budgeted_ck = store
        .create_client_key(KeyProfile {
            name: "budgeted-user".into(),
            daily_budget_usd: Some(1.15),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let expired_ck = store
        .create_client_key(KeyProfile {
            name: "expired-user".into(),
            expires_at: Some(Utc::now() - ChronoDuration::minutes(5)),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let tpm_ck = store
        .create_client_key(KeyProfile {
            name: "tpm-user".into(),
            tpm_limit: 800,
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    let exp_res = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&expired_ck)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(exp_res.status(), 401);
    assert!(exp_res.text().await.unwrap().contains("expired"));

    let r1 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&budgeted_ck)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "c1"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    assert!(r1.headers().get("x-rrouter-budget-warning").is_none());
    let b1: Value = r1.json().await.unwrap();
    assert_eq!(b1["choices"][0]["message"]["content"], "via-k1");

    tokio::time::sleep(Duration::from_millis(40)).await;

    let r2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&budgeted_ck)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "c2"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    let warn_hdr = r2
        .headers()
        .get("x-rrouter-budget-warning")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(warn_hdr.contains("daily budget"), "{warn_hdr}");
    let b2: Value = r2.json().await.unwrap();
    assert_eq!(b2["choices"][0]["message"]["content"], "via-k2");

    tokio::time::sleep(Duration::from_millis(40)).await;

    let r3 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&budgeted_ck)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "c3"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), 429);

    store
        .import_bulk_provider_keys(
            "openai",
            "k3, sk-quota-k3-3333\n",
            BulkKeyImportOptions::default(),
        )
        .unwrap();

    let tpm1 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&tpm_ck)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "t1"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(tpm1.status(), 200);
    tokio::time::sleep(Duration::from_millis(40)).await;

    let tpm2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&tpm_ck)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "t2"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(tpm2.status(), 429);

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

    let bulk_created_resp = http
        .post(format!("{gw_url}/admin/api/keys/bulk-create"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "count": 3,
            "name_prefix": "team-dev"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(bulk_created_resp.status(), 201);
    let bulk_created: Vec<Value> = bulk_created_resp.json().await.unwrap();
    assert_eq!(bulk_created.len(), 3);
    let team_key = bulk_created[0]["raw_key"].as_str().unwrap().to_string();
    let created_ids: Vec<String> = bulk_created
        .iter()
        .map(|v| v["record"]["id"].as_str().unwrap().to_string())
        .collect();

    let img_res = http
        .post(format!("{gw_url}/v1/images/generations"))
        .bearer_auth(&team_key)
        .json(&json!({ "model": "openai/dall-e-3", "prompt": "cat", "n": 2 }))
        .send()
        .await
        .unwrap();
    assert_eq!(img_res.status(), 200);

    let hedge_res = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&team_key)
        .json(&json!({
            "model": "hedged",
            "messages": [{"role": "user", "content": "long prompt text to verify hedge lost cost estimation"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hedge_res.status(), 200);

    tokio::time::sleep(Duration::from_millis(350)).await;

    let summary: Value = http
        .get(format!("{gw_url}/admin/api/summary"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(summary["hedge_lost_requests"].as_u64().unwrap() >= 1);
    assert!(summary["hedge_estimated_cost_usd"].as_f64().unwrap() > 0.0);

    let rev_resp = http
        .post(format!("{gw_url}/admin/api/keys/bulk-revoke"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({ "key_ids": created_ids }))
        .send()
        .await
        .unwrap();
    assert_eq!(rev_resp.status(), 200);
    assert_eq!(rev_resp.json::<Value>().await.unwrap()["revoked"], 3);

    let after_revoke = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&team_key)
        .json(&json!({"model": "openai/gpt-4o", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(after_revoke.status(), 401);
}

#[tokio::test]
async fn f16_vision_adapter_and_media_endpoints_billed_and_logged() {
    let mock_tts = || async {
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "audio/mpeg")],
            b"ID3FAKEAUDIO".to_vec(),
        )
            .into_response()
    };
    let mock_stt_no_duration =
        || async { (StatusCode::OK, Json(json!({ "text": "hello from audio" }))).into_response() };
    let mock_video = || async {
        (
            StatusCode::OK,
            Json(json!({ "id": "up_vid_1", "status": "queued" })),
        )
            .into_response()
    };

    let upstream_url = spawn_server(
        Router::new()
            .route("/v1/chat/completions", post(mock_chat))
            .route("/v1/images/generations", post(mock_images))
            .route("/v1/audio/speech", post(mock_tts))
            .route("/v1/audio/transcriptions", post(mock_stt_no_duration))
            .route("/v1/videos", post(mock_video))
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

    store
        .upsert_provider(
            ProviderConfig {
                id: "openai".into(),
                name: "OpenAI Mock".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec![
                    "text-only".into(),
                    "vision-m".into(),
                    "dall-e-3".into(),
                    "tts-1".into(),
                    "whisper-1".into(),
                    "sora-1".into(),
                ],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();

    store
        .upsert_model_flags(rrouter_core::ModelFlags {
            provider_id: "openai".into(),
            model: "text-only".into(),
            supports_vision: false,
            supports_tools: true,
            supports_reasoning: false,
            free_tier_data_policy: false,
        })
        .unwrap();
    store
        .upsert_model_flags(rrouter_core::ModelFlags {
            provider_id: "openai".into(),
            model: "vision-m".into(),
            supports_vision: true,
            supports_tools: true,
            supports_reasoning: false,
            free_tier_data_policy: false,
        })
        .unwrap();

    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "text-only".into(),
            input_per_million: 500.0,
            output_per_million: 500.0,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "vision-m".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "dall-e-3".into(),
            image_per_unit: 0.05,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "tts-1".into(),
            audio_per_million_chars: 15_000.0,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "whisper-1".into(),
            audio_per_minute: 0.60,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "sora-1".into(),
            video_per_second: 0.10,
            ..ModelPrice::default()
        })
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "adapted".into(),
            targets: vec![RouteTarget {
                provider_id: "openai".into(),
                model: "text-only".into(),
                ..RouteTarget::default()
            }],
            pick: PickStrategy::Ordered,
            tries: 1,
            vision_adapter: VisionAdapterConfig {
                enabled: true,
                vision_targets: vec![RouteTarget {
                    provider_id: "openai".into(),
                    model: "vision-m".into(),
                    ..RouteTarget::default()
                }],
                ..VisionAdapterConfig::default()
            },
            ..RouteConfig::default()
        })
        .unwrap();

    // Vision key has $1.20 daily budget: text-only costs $0.50, vision-m costs $1.00 -> total $1.50 >= $1.20
    let vision_ck = store
        .create_client_key(KeyProfile {
            name: "vision-user".into(),
            daily_budget_usd: Some(1.20),
            ..KeyProfile::default()
        })
        .unwrap();

    let media_ck = store
        .create_client_key(KeyProfile {
            name: "media-user".into(),
            daily_budget_usd: Some(10.0),
            ..KeyProfile::default()
        })
        .unwrap();

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let budget = state.budget.clone();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    // 1. Vision adapter call must be billed to vision-user and logged
    let v_res = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&vision_ck.raw_key)
        .json(&json!({
            "model": "adapted",
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "what is this?" },
                    { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
                ]
            }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(v_res.status(), 200);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let statuses = budget.client_budget_statuses(&store.snapshot());
    let v_status = statuses
        .iter()
        .find(|s| s.key_id == vision_ck.record.id)
        .unwrap();
    assert!(
        v_status.daily_spent_usd >= 1.49,
        "vision adapter cost ($1.00) + main model ($0.50) should be billed, got ${}",
        v_status.daily_spent_usd
    );
    let logs = store.recent_live_logs();
    assert!(
        logs.iter()
            .any(|l| l.model == "vision-m" && l.estimated_cost_usd.unwrap_or(0.0) > 0.0),
        "expected vision adapter log entry with cost > 0: {logs:?}"
    );
    // Next call must be blocked by budget (since $1.50 >= $1.20)
    let v_res2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&vision_ck.raw_key)
        .json(&json!({
            "model": "openai/text-only",
            "messages": [{ "role": "user", "content": "next" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(v_res2.status(), 429);

    // 2. STT without duration in response, TTS, images, video must all be billed and logged
    let stt_body = "--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\nAAAA\r\n--B--\r\n";
    let stt_res = http
        .post(format!(
            "{gw_url}/v1/audio/transcriptions?model=openai/whisper-1"
        ))
        .bearer_auth(&media_ck.raw_key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=B")
        .body(stt_body)
        .send()
        .await
        .unwrap();
    assert_eq!(stt_res.status(), 200);

    let tts_res = http
        .post(format!("{gw_url}/v1/audio/speech"))
        .bearer_auth(&media_ck.raw_key)
        .json(&json!({ "model": "openai/tts-1", "input": "hello world", "voice": "alloy" }))
        .send()
        .await
        .unwrap();
    assert_eq!(tts_res.status(), 200);

    let img_res = http
        .post(format!("{gw_url}/v1/images/generations"))
        .bearer_auth(&media_ck.raw_key)
        .json(&json!({ "model": "openai/dall-e-3", "prompt": "cat", "n": 1 }))
        .send()
        .await
        .unwrap();
    assert_eq!(img_res.status(), 200);

    let vid_res = http
        .post(format!("{gw_url}/v1/videos"))
        .bearer_auth(&media_ck.raw_key)
        .json(&json!({ "model": "openai/sora-1", "prompt": "dog", "seconds": 4 }))
        .send()
        .await
        .unwrap();
    assert_eq!(vid_res.status(), 200);

    tokio::time::sleep(Duration::from_millis(80)).await;
    let all_logs = store.recent_live_logs();
    for ep in [
        "/v1/audio/transcriptions",
        "/v1/audio/speech",
        "/v1/images/generations",
        "/v1/videos",
    ] {
        let entry = all_logs
            .iter()
            .find(|l| l.endpoint == ep && l.key_id.as_deref() == Some(&media_ck.record.id));
        assert!(entry.is_some(), "missing log for {ep}");
        assert!(
            entry.unwrap().estimated_cost_usd.unwrap_or(0.0) > 0.0,
            "expected cost > 0 for {ep}, got {:?}",
            entry.unwrap().estimated_cost_usd
        );
    }
    let m_status = budget
        .client_budget_statuses(&store.snapshot())
        .into_iter()
        .find(|s| s.key_id == media_ck.record.id)
        .unwrap();
    assert!(
        m_status.daily_spent_usd > 0.45,
        "expected media spend > $0.45 (video $0.40 + img $0.05 + stt + tts), got ${}",
        m_status.daily_spent_usd
    );
}

#[tokio::test]
async fn f15_parallel_requests_respect_budget_and_token_reservations() {
    let slow_mock = |Json(body): Json<Value>| async move {
        let model = body.get("model").and_then(Value::as_str).unwrap_or("");
        if model == "fail-up" {
            return (StatusCode::INTERNAL_SERVER_ERROR, "err").into_response();
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        (
            StatusCode::OK,
            Json(json!({
                "id": "cmpl-f15",
                "object": "chat.completion",
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "ok" },
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 50,
                    "completion_tokens": 50,
                    "total_tokens": 100
                }
            })),
        )
            .into_response()
    };

    let upstream_url = spawn_server(
        Router::new()
            .route("/v1/chat/completions", post(slow_mock))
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
    store
        .upsert_provider(
            ProviderConfig {
                id: "openai".into(),
                name: "OpenAI Slow".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["slow-m".into(), "fail-up".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "slow-m".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..ModelPrice::default()
        })
        .unwrap();

    // Key 1: daily_token_limit = 300 (budget for 3 requests of ~100 tokens)
    let tok_ck = store
        .create_client_key(KeyProfile {
            name: "f15-tok".into(),
            daily_token_limit: Some(300),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    // Key 2: daily_budget_usd = $0.30 (budget for 3 requests of ~$0.10)
    let usd_ck = store
        .create_client_key(KeyProfile {
            name: "f15-usd".into(),
            daily_budget_usd: Some(0.30),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    // Key 3: verifies failed request releases its reservation
    let rel_ck = store
        .create_client_key(KeyProfile {
            name: "f15-release".into(),
            daily_token_limit: Some(100),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    // 20 parallel requests against daily_token_limit=300
    let mut handles = Vec::new();
    for _ in 0..20 {
        let client = http.clone();
        let url = format!("{gw_url}/v1/chat/completions");
        let key = tok_ck.clone();
        handles.push(tokio::spawn(async move {
            client
                .post(url)
                .bearer_auth(key)
                .json(&json!({
                    "model": "openai/slow-m",
                    "max_tokens": 90,
                    "messages": [{"role": "user", "content": "hello world prompt text with ~10 tokens total here"}]
                }))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }));
    }
    let mut tok_ok = 0usize;
    let mut tok_429 = 0usize;
    for h in handles {
        match h.await.unwrap() {
            200 => tok_ok += 1,
            429 => tok_429 += 1,
            other => panic!("unexpected status: {other}"),
        }
    }
    assert!(
        (1..=3).contains(&tok_ok),
        "expected 1..=3 ok for daily_token_limit=300, got ok={tok_ok}, 429={tok_429}"
    );
    assert_eq!(tok_ok + tok_429, 20);

    // 20 parallel requests against daily_budget_usd=0.30
    let mut usd_handles = Vec::new();
    for _ in 0..20 {
        let client = http.clone();
        let url = format!("{gw_url}/v1/chat/completions");
        let key = usd_ck.clone();
        usd_handles.push(tokio::spawn(async move {
            client
                .post(url)
                .bearer_auth(key)
                .json(&json!({
                    "model": "openai/slow-m",
                    "max_tokens": 90,
                    "messages": [{"role": "user", "content": "hello world prompt text with ~10 tokens total here"}]
                }))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }));
    }
    let mut usd_ok = 0usize;
    let mut usd_429 = 0usize;
    for h in usd_handles {
        match h.await.unwrap() {
            200 => usd_ok += 1,
            429 => usd_429 += 1,
            other => panic!("unexpected status: {other}"),
        }
    }
    assert!(
        (1..=3).contains(&usd_ok),
        "expected 1..=3 ok for daily_budget_usd=0.30, got ok={usd_ok}, 429={usd_429}"
    );
    assert_eq!(usd_ok + usd_429, 20);

    // Failed upstream call must release its reservation so a subsequent call succeeds
    let fail_res = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&rel_ck)
        .json(&json!({
            "model": "openai/fail-up",
            "max_tokens": 90,
            "messages": [{"role": "user", "content": "hello world prompt"}]
        }))
        .send()
        .await
        .unwrap();
    assert!(fail_res.status().as_u16() >= 500);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ok_after_fail = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&rel_ck)
        .json(&json!({
            "model": "openai/slow-m",
            "max_tokens": 90,
            "messages": [{"role": "user", "content": "hello world prompt"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(ok_after_fail.status(), 200);
}

#[tokio::test]
async fn carbon_f02_zero_spend_overshoot_wildcard_default_route_and_responses_state_budget() {
    let upstream_url = spawn_server(
        Router::new()
            .route(
                "/v1/chat/completions",
                post(|| async {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Json(json!({
                        "id": "chatcmpl-f02",
                        "object": "chat.completion",
                        "model": "slow-m",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 10, "completion_tokens": 90, "total_tokens": 100}
                    }))
                }),
            )
            .route(
                "/v1/images/generations",
                post(|| async {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    Json(json!({"created": 1, "data": [{"b64_json": "AAAA"}]}))
                }),
            ),
    )
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        responses_state_enabled: true,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "openai".into(),
                name: "OpenAI".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["slow-m".into(), "dall-e-3".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_route(RouteConfig {
            name: "gpt-*".into(),
            targets: vec![RouteTarget {
                provider_id: "openai".into(),
                model: "slow-m".into(),
                ..RouteTarget::default()
            }],
            ..RouteConfig::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "slow-m".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "dall-e-3".into(),
            image_per_unit: 0.10,
            ..ModelPrice::default()
        })
        .unwrap();

    // 1. Overshoot on zero spend must be blocked for USD, tokens, and TPM
    let tiny_usd = store
        .create_client_key(KeyProfile {
            name: "tiny-usd".into(),
            daily_budget_usd: Some(0.05),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let tiny_tpm = store
        .create_client_key(KeyProfile {
            name: "tiny-tpm".into(),
            tpm_limit: 100,
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let tiny_daily_tok = store
        .create_client_key(KeyProfile {
            name: "tiny-daily-tok".into(),
            daily_token_limit: Some(100),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    // 2. Wildcard route & default_route USD burst
    let wild_usd = store
        .create_client_key(KeyProfile {
            name: "wild-usd".into(),
            daily_budget_usd: Some(0.30),
            default_route: Some("gpt-*".into()),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    // 3. Media burst key ($0.25 limit, $0.10/image -> max 2 concurrent)
    let img_usd = store
        .create_client_key(KeyProfile {
            name: "img-usd".into(),
            daily_budget_usd: Some(0.25),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    // Zero-spend overshoot checks
    let r_usd = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&tiny_usd)
        .json(&json!({
            "model": "openai/slow-m",
            "max_tokens": 500,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_usd.status().as_u16(),
        429,
        "single request exceeding $0.05 daily budget from $0 spend must be rejected"
    );

    let r_tpm = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&tiny_tpm)
        .json(&json!({
            "model": "openai/slow-m",
            "max_tokens": 500,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_tpm.status().as_u16(),
        429,
        "single request exceeding 100 TPM from 0 usage must be rejected"
    );

    let r_tok = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&tiny_daily_tok)
        .json(&json!({
            "model": "openai/slow-m",
            "max_tokens": 500,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_tok.status().as_u16(),
        429,
        "single request exceeding 100 daily_token_limit from 0 usage must be rejected"
    );

    // Wildcard route burst (10 parallel against $0.30 daily budget, ~$0.10 each)
    let mut wild_handles = Vec::new();
    for i in 0..10 {
        let client = http.clone();
        let url = format!("{gw_url}/v1/chat/completions");
        let key = wild_usd.clone();
        let model = if i % 2 == 0 { "gpt-4o-mini" } else { "" };
        wild_handles.push(tokio::spawn(async move {
            client
                .post(url)
                .bearer_auth(key)
                .json(&json!({
                    "model": model,
                    "max_tokens": 90,
                    "messages": [{"role": "user", "content": "hello world prompt text with ~10 tokens"}]
                }))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }));
    }
    let mut wild_ok = 0usize;
    for h in wild_handles {
        if h.await.unwrap() == 200 {
            wild_ok += 1;
        }
    }
    assert!(
        (1..=3).contains(&wild_ok),
        "wildcard/default_route burst must reserve USD and allow at most 3, got {wild_ok}"
    );

    // Media /v1/images/generations burst (8 parallel against $0.25 daily budget, $0.10/image)
    let mut img_handles = Vec::new();
    for _ in 0..8 {
        let client = http.clone();
        let url = format!("{gw_url}/v1/images/generations");
        let key = img_usd.clone();
        img_handles.push(tokio::spawn(async move {
            client
                .post(url)
                .bearer_auth(key)
                .json(&json!({
                    "model": "openai/dall-e-3",
                    "prompt": "a sunset",
                    "n": 1
                }))
                .send()
                .await
                .unwrap()
                .status()
                .as_u16()
        }));
    }
    let mut img_ok = 0usize;
    for h in img_handles {
        if h.await.unwrap() == 200 {
            img_ok += 1;
        }
    }
    assert!(
        (1..=2).contains(&img_ok),
        "media image burst must reserve USD and allow at most 2, got {img_ok}"
    );

    // ResponsesStatePlugin runs BEFORE BudgetPlugin so previous_response_id history is counted
    let resp_key = store
        .create_client_key(KeyProfile {
            name: "resp-state-budget".into(),
            daily_token_limit: Some(180),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let first_input = "a".repeat(320); // ~80 input tokens
    let r1 = http
        .post(format!("{gw_url}/v1/responses"))
        .bearer_auth(&resp_key)
        .json(&json!({
            "model": "openai/slow-m",
            "input": first_input,
            "max_output_tokens": 10
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    let r1_body: serde_json::Value = r1.json().await.unwrap();
    let prev_id = r1_body["id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(50)).await;
    // After r1 recorded 100 tokens (from mock usage), remaining budget is 80 tokens.
    // A tiny follow-up input ("ok") WITH previous_response_id (~80+ tokens history + max_output_tokens=20)
    // must exceed remaining 80 tokens and return 429!
    let r2 = http
        .post(format!("{gw_url}/v1/responses"))
        .bearer_auth(&resp_key)
        .json(&json!({
            "model": "openai/slow-m",
            "previous_response_id": prev_id,
            "input": "ok",
            "max_output_tokens": 20
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r2.status().as_u16(),
        429,
        "BudgetPlugin must run after ResponsesStatePlugin so prior turn history is counted in reservation"
    );
}

#[tokio::test]
async fn claude1_client_disconnect_after_upstream_dispatch_bills_output_tokens_and_blocks_next() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let upstream_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = upstream_hits.clone();
    let upstream_url = spawn_server(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let hits = hits_clone.clone();
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(120)).await;
                Json(json!({
                    "id": "chatcmpl-abort",
                    "object": "chat.completion",
                    "model": "slow-m",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "long generated output"}, "finish_reason": "stop"}],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 55, "total_tokens": 60}
                }))
            }
        }),
    ))
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "openai".into(),
                name: "OpenAI".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["slow-m".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_price(ModelPrice {
            provider_id: "openai".into(),
            model: "slow-m".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..ModelPrice::default()
        })
        .unwrap();

    let created = store
        .create_client_key(KeyProfile {
            name: "abort-100".into(),
            daily_token_limit: Some(100),
            ..KeyProfile::default()
        })
        .unwrap();

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state.clone())).await;
    let http = reqwest::Client::new();

    // Send 20 requests and abort each shortly after upstream receives it (35ms < 120ms upstream latency)
    for _ in 0..20 {
        let req = http
            .post(format!("{gw_url}/v1/chat/completions"))
            .bearer_auth(&created.raw_key)
            .json(&json!({
                "model": "openai/slow-m",
                "max_tokens": 60,
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .timeout(Duration::from_millis(40))
            .send();
        let _ = req.await;
        // Let detached upstream finish & reconcile occasionally
        tokio::time::sleep(Duration::from_millis(160)).await;
    }

    // Wait for any in-flight detached task to finish
    tokio::time::sleep(Duration::from_millis(200)).await;

    let statuses = state.budget.client_budget_statuses(&store.snapshot());
    let ks = statuses.iter().find(|s| s.key_name == "abort-100").unwrap();
    let hits = upstream_hits.load(Ordering::SeqCst);

    // Must NOT allow 20 upstream hits on a 100-token limit! At most 1 (60 tokens, then 60+61>100 rejected)
    assert!(
        hits <= 2,
        "20x client aborts must not bypass 100-token limit; upstream was hit {hits} times (recorded {} tokens)",
        ks.daily_tokens_used
    );
    assert!(
        ks.daily_tokens_used >= 60,
        "detached disconnect billing must charge actual output tokens (>=60), got only {} (input-only leak!)",
        ks.daily_tokens_used
    );

    // Next request must be rejected with 429 because remaining budget (<40) cannot cover max_tokens=60
    let blocked = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&created.raw_key)
        .json(&json!({
            "model": "openai/slow-m",
            "max_tokens": 60,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status().as_u16(), 429);
}
