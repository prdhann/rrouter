#![allow(clippy::unwrap_used, clippy::expect_used)]

use axum::body::Body;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use rrouter_core::{
    ApiFormat, BootConfig, KeyProfile, PickStrategy, ProviderConfig, RouteConfig, RouteTarget,
    TimeoutPolicy, VendorPreset, VisionAdapterConfig,
};
use rrouter_server::{build_router, AppState};
use rrouter_store::{GatewayStore, SecretCipher};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn sse(chunks: Vec<Vec<u8>>) -> Response {
    let stream = futures_util::stream::iter(chunks).then_delay();
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}

trait Delayed {
    fn then_delay(self) -> futures_util::stream::BoxStream<'static, Result<Bytes, std::io::Error>>;
}
impl<S: futures_util::Stream<Item = Vec<u8>> + Send + 'static> Delayed for S {
    fn then_delay(self) -> futures_util::stream::BoxStream<'static, Result<Bytes, std::io::Error>> {
        use futures_util::StreamExt;
        self.then(|c| async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(Bytes::from(c))
        })
        .boxed()
    }
}

async fn mock(Json(body): Json<Value>) -> Response {
    let model = body["model"].as_str().unwrap_or("");
    let delta = |t: &str| {
        format!("data: {{\"id\":\"c1\",\"model\":\"m\",\"choices\":[{{\"delta\":{{\"content\":\"{t}\"}}}}]}}\n\n")
    };
    let done = "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
    let stream = body["stream"].as_bool().unwrap_or(false);
    let model = if model == "utf8" && !stream {
        "ok"
    } else {
        model
    };
    match model {
        "fail" => (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response(),
        "utf8" => {
            let all = format!("{}{done}", delta("héllo 🚀")).into_bytes();

            let at = all.windows(4).position(|w| w == "🚀".as_bytes()).unwrap() + 2;
            sse(vec![all[..at].to_vec(), all[at..].to_vec()])
        }
        "stream-error" => sse(vec![
            delta("partial").into_bytes(),
            b"data: {\"error\":{\"message\":\"overloaded\"}}\n\n".to_vec(),
        ]),
        "truncated" => sse(vec![delta("partial").into_bytes()]),
        "slow-stream" => {
            let mut chunks: Vec<Vec<u8>> = (0..30)
                .map(|_| delta("hello world token chunk ").into_bytes())
                .collect();
            chunks.push(done.as_bytes().to_vec());
            sse(chunks)
        }
        _ => Json(json!({"id":"chatcmpl-x","object":"chat.completion","model":"m",
            "choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
        .into_response(),
    }
}

async fn serve(app: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            l,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
    });
    format!("http://{addr}")
}

struct Gw {
    url: String,
    key_a: String,
    key_b: String,
    store: Arc<GatewayStore>,
    http: reqwest::Client,
}

impl Gw {
    async fn post(&self, path: &str, key: &str, body: Value) -> (u16, String) {
        let r = self
            .http
            .post(format!("{}{path}", self.url))
            .bearer_auth(key)
            .json(&body)
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.text().await.unwrap_or_default())
    }
    async fn chat(&self, model: &str, stream: bool) -> (u16, String) {
        let body =
            json!({"model":model,"stream":stream,"messages":[{"role":"user","content":"hi"}]});
        self.post("/v1/chat/completions", &self.key_a, body).await
    }
}

async fn gateway() -> Gw {
    let upstream = serve(
        Router::new()
            .route("/v1/chat/completions", post(mock))
            .layer(axum::extract::DefaultBodyLimit::disable()),
    )
    .await;
    let boot = BootConfig {
        db_path: ":memory:".into(),
        responses_state_enabled: true,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    let models = [
        "ok",
        "fail",
        "utf8",
        "stream-error",
        "truncated",
        "slow-stream",
    ];
    store
        .upsert_provider(
            ProviderConfig {
                id: "mock".into(),
                name: "mock".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream,
                extra_headers: HashMap::new(),
                timeouts: TimeoutPolicy::default(),
                models: models.iter().map(|m| m.to_string()).collect(),
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "hedge-fast-fail".into(),
            targets: ["fail", "utf8"]
                .iter()
                .map(|m| RouteTarget {
                    provider_id: "mock".into(),
                    model: (*m).into(),
                    ..RouteTarget::default()
                })
                .collect(),
            pick: PickStrategy::Ordered,
            tries: 2,
            retry_count: 0,
            retry_backoff_ms: 10,
            hedge_delay_ms: Some(5_000),
            vision_adapter: VisionAdapterConfig::default(),
            ..RouteConfig::default()
        })
        .unwrap();
    let key = |name: &str| {
        store
            .create_client_key(KeyProfile {
                name: name.into(),
                ..KeyProfile::default()
            })
            .unwrap()
            .raw_key
    };
    let (key_a, key_b) = (key("a"), key("b"));
    let url = serve(build_router(
        AppState::new(boot, store.clone(), vec![]).unwrap(),
    ))
    .await;
    Gw {
        url,
        key_a,
        key_b,
        store,
        http: reqwest::Client::new(),
    }
}

#[tokio::test]
async fn hedge_survives_primary_failing_early_non_stream() {
    let gw = gateway().await;

    let (status, body) = gw.chat("hedge-fast-fail", false).await;
    assert_eq!(status, 200, "{body}");
}

#[tokio::test]
async fn hedge_survives_primary_failing_early_stream() {
    let gw = gateway().await;
    let (status, body) = gw.chat("hedge-fast-fail", true).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("llo"), "{body}");
}

#[tokio::test]
async fn utf8_split_across_chunks_is_preserved() {
    let gw = gateway().await;
    let (_, body) = gw.chat("mock/utf8", true).await;
    assert!(body.contains("héllo 🚀"), "{body}");
}

#[tokio::test]
async fn body_above_two_megabytes_is_accepted() {
    let gw = gateway().await;
    let big = "a".repeat(3 * 1024 * 1024);
    let body = json!({"model":"mock/ok","messages":[{"role":"user","content":big}]});
    let (status, text) = gw.post("/v1/chat/completions", &gw.key_a, body).await;
    assert_eq!(status, 200, "{text}");
}

#[tokio::test]
async fn failed_stream_requests_are_logged() {
    let gw = gateway().await;
    let (status, _) = gw.chat("mock/fail", true).await;
    assert!(status >= 500);
    assert_eq!(gw.store.recent_live_logs().len(), 1);
}

#[tokio::test]
async fn in_stream_error_and_truncation_are_reported() {
    let gw = gateway().await;
    for model in ["mock/stream-error", "mock/truncated"] {
        let (_, body) = gw.chat(model, true).await;
        assert!(body.contains("\"error\""), "{model}: {body}");
    }
}

#[tokio::test]
async fn responses_state_is_saved_for_streams_and_private_per_key() {
    let gw = gateway().await;
    let first = json!({"model":"mock/utf8","stream":true,"input":"hi"});
    let (status, _) = gw.post("/v1/responses", &gw.key_a, first).await;
    assert_eq!(status, 200);
    let next = json!({"model":"mock/ok","previous_response_id":"c1","input":"again"});
    let (other, _) = gw.post("/v1/responses", &gw.key_b, next.clone()).await;
    assert_eq!(other, 404);
    let (own, body) = gw.post("/v1/responses", &gw.key_a, next).await;
    assert_eq!(own, 200, "{body}");
}

#[tokio::test]
async fn repeated_admin_login_failures_are_throttled() {
    let gw = gateway().await;
    let mut last = 0;
    for _ in 0..11 {
        let body = json!({"username":"admin","password":"wrong"});
        last = gw.post("/admin/api/login", "", body).await.0;
    }
    assert_eq!(last, 429);
}

#[test]
fn changes_from_another_process_are_reloaded() {
    let path = std::env::temp_dir().join(format!("rr-{}.db", uuid::Uuid::new_v4()));
    let boot = BootConfig {
        db_path: path.to_string_lossy().into_owned(),
        ..BootConfig::default()
    };
    let server = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    let cli = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    let mut seen = None;
    server.reload_if_changed(&mut seen).unwrap();
    let created = cli
        .create_client_key(KeyProfile {
            name: "x".into(),
            ..KeyProfile::default()
        })
        .unwrap();
    server.reload_if_changed(&mut seen).unwrap();
    assert!(server.verify_client_key(&created.raw_key).is_some());
    cli.revoke_client_key(&created.record.id).unwrap();
    server.reload_if_changed(&mut seen).unwrap();
    assert!(server.verify_client_key(&created.raw_key).is_none());
    let _ = std::fs::remove_file(path);
}

#[tokio::test]
async fn f02_stream_client_disconnect_is_logged_and_billed() {
    let gw = gateway().await;
    gw.store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "mock".into(),
            model: "slow-stream".into(),
            input_per_million: 10.0,
            output_per_million: 30.0,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();

    let mut resp = gw
        .http
        .post(format!("{}/v1/chat/completions", gw.url))
        .bearer_auth(&gw.key_a)
        .json(&json!({
            "model": "mock/slow-stream",
            "stream": true,
            "messages": [{"role": "user", "content": "tell me a very long story about rust programming"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    // Read first two chunks, then abruptly drop the client response to simulate disconnect
    let _ = resp.chunk().await.unwrap();
    let _ = resp.chunk().await.unwrap();
    drop(resp);

    let mut log = None;
    for _ in 0..40 {
        let logs = gw.store.recent_live_logs();
        if let Some(entry) = logs.into_iter().next() {
            log = Some(entry);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let entry = log.unwrap();
    assert_eq!(entry.outcome.as_str(), "client_disconnect");
    assert!(
        entry.input_tokens.unwrap_or(0) > 0,
        "expected estimated input_tokens > 0, got {:?}",
        entry.input_tokens
    );
    assert!(
        entry.output_tokens.unwrap_or(0) > 0,
        "expected estimated output_tokens > 0, got {:?}",
        entry.output_tokens
    );
    assert!(
        entry.estimated_cost_usd.unwrap_or(0.0) > 0.0,
        "expected estimated_cost_usd > 0, got {:?}",
        entry.estimated_cost_usd
    );
}

#[tokio::test]
async fn f03_exact_cache_hit_enforces_rpm_and_concurrency_limits() {
    let gw = gateway().await;
    gw.store
        .upsert_route(RouteConfig {
            name: "cached-route".into(),
            exact_cache_ttl_secs: Some(600),
            targets: vec![RouteTarget {
                provider_id: "mock".into(),
                model: "ok".into(),
                ..RouteTarget::default()
            }],
            ..RouteConfig::default()
        })
        .unwrap();

    // rpm_limit = 1: 1st request populates cache (MISS), 2nd identical request must be 429
    let key_rpm1 = gw
        .store
        .create_client_key(KeyProfile {
            name: "rpm1-cache".into(),
            rpm_limit: 1,
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let body = json!({"model": "cached-route", "messages": [{"role": "user", "content": "same"}]});
    let r1 = gw
        .http
        .post(format!("{}/v1/chat/completions", gw.url))
        .bearer_auth(&key_rpm1)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(
        r1.headers()
            .get("x-rrouter-cache")
            .and_then(|v| v.to_str().ok()),
        Some("MISS")
    );

    let r2 = gw
        .http
        .post(format!("{}/v1/chat/completions", gw.url))
        .bearer_auth(&key_rpm1)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r2.status().as_u16(),
        429,
        "second request (cache HIT) must be rejected when rpm_limit=1"
    );

    // rpm_limit = 2: 1st MISS (200), 2nd HIT (200), 3rd HIT (429)
    let key_rpm2 = gw
        .store
        .create_client_key(KeyProfile {
            name: "rpm2-cache".into(),
            rpm_limit: 2,
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let r1 = gw
        .http
        .post(format!("{}/v1/chat/completions", gw.url))
        .bearer_auth(&key_rpm2)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status().as_u16(), 200);
    assert_eq!(
        r1.headers()
            .get("x-rrouter-cache")
            .and_then(|v| v.to_str().ok()),
        Some("MISS")
    );

    let r2 = gw
        .http
        .post(format!("{}/v1/chat/completions", gw.url))
        .bearer_auth(&key_rpm2)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status().as_u16(), 200);
    assert_eq!(
        r2.headers()
            .get("x-rrouter-cache")
            .and_then(|v| v.to_str().ok()),
        Some("HIT")
    );

    let r3 = gw
        .http
        .post(format!("{}/v1/chat/completions", gw.url))
        .bearer_auth(&key_rpm2)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r3.status().as_u16(),
        429,
        "third request (cache HIT) must be rejected when rpm_limit=2"
    );
}

#[tokio::test]
async fn f04_login_rate_limit_ignores_spoofed_xff_by_default() {
    let gw = gateway().await;
    let mut statuses = Vec::new();
    for i in 0..25 {
        let r = gw
            .http
            .post(format!("{}/admin/api/login", gw.url))
            .header("x-forwarded-for", format!("10.0.0.{i}"))
            .json(&json!({"username": "admin", "password": "wrong"}))
            .send()
            .await
            .unwrap();
        statuses.push(r.status().as_u16());
    }
    assert!(
        statuses.contains(&429),
        "spoofed X-Forwarded-For from untrusted peer must still hit 429, got: {statuses:?}"
    );
    assert_eq!(
        statuses[..10].iter().filter(|&&s| s == 401).count(),
        10,
        "first 10 failed logins should be 401: {statuses:?}"
    );
    assert!(
        statuses[10..].iter().all(|&s| s == 429),
        "attempts after 10 should all be 429: {statuses:?}"
    );
}

#[test]
fn f04_extract_client_ip_parses_xff_right_to_left_only_for_trusted_proxies() {
    use rrouter_server::admin::extract_client_ip;
    let peer: std::net::SocketAddr = "10.0.0.5:54321".parse().unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "x-forwarded-for",
        "1.2.3.4, 203.0.113.7, 10.0.0.9".parse().unwrap(),
    );

    // Without trusted_proxies, peer IP is always returned
    assert_eq!(extract_client_ip(&headers, Some(peer), &[]), "10.0.0.5");

    // With 10.0.0.0/8 trusted, right-to-left skips 10.0.0.9 and picks 203.0.113.7 (ignoring spoofed left 1.2.3.4)
    let trusted = vec!["10.0.0.0/8".to_string()];
    assert_eq!(
        extract_client_ip(&headers, Some(peer), &trusted),
        "203.0.113.7"
    );

    // Untrusted peer cannot spoof XFF even when trusted_proxies is configured
    let untrusted_peer: std::net::SocketAddr = "198.51.100.2:12345".parse().unwrap();
    assert_eq!(
        extract_client_ip(&headers, Some(untrusted_peer), &trusted),
        "198.51.100.2"
    );
}

#[tokio::test]
async fn f24_loopback_serve_refuses_missing_or_default_admin_password() {
    use rrouter_server::auth::enforce_admin_password_policy_with;

    let loopback = BootConfig {
        bind: "127.0.0.1:8080".into(),
        db_path: ":memory:".into(),
        ..BootConfig::default()
    };
    assert!(enforce_admin_password_policy_with(&loopback, None).is_err());
    assert!(enforce_admin_password_policy_with(&loopback, Some("rrouter-admin")).is_err());
    assert!(enforce_admin_password_policy_with(&loopback, Some("short7")).is_err());
    assert!(enforce_admin_password_policy_with(&loopback, Some("strong-pass-123")).is_ok());

    let loopback_dev = BootConfig {
        insecure_dev: true,
        ..loopback.clone()
    };
    assert!(enforce_admin_password_policy_with(&loopback_dev, None).is_ok());

    // Even with --insecure-dev, non-loopback bind still requires a strong password
    let public_dev = BootConfig {
        bind: "0.0.0.0:8080".into(),
        insecure_dev: true,
        ..loopback
    };
    assert!(enforce_admin_password_policy_with(&public_dev, None).is_err());
    assert!(enforce_admin_password_policy_with(&public_dev, Some("strong-pass-123")).is_ok());

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    let state = AppState::new(boot, store, vec![]).unwrap();

    if std::env::var("RROUTER_ADMIN_PASSWORD")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .is_none()
    {
        let timed =
            tokio::time::timeout(Duration::from_millis(400), rrouter_server::serve(state)).await;
        assert!(
            timed.is_ok(),
            "serve() must refuse startup immediately instead of binding without RROUTER_ADMIN_PASSWORD"
        );
        let err = timed.unwrap().unwrap_err();
        assert!(
            err.message.contains("RROUTER_ADMIN_PASSWORD"),
            "expected error mentioning RROUTER_ADMIN_PASSWORD, got: {}",
            err.message
        );
    }
}

#[tokio::test]
async fn f25_upstream_redirect_never_leaks_credentials_to_other_host() {
    use parking_lot::Mutex;

    let leaked: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
    let leaked_b = leaked.clone();

    let l_b = tokio::net::TcpListener::bind("127.0.0.2:0").await.unwrap();
    let addr_b = l_b.local_addr().unwrap();
    let app_b = Router::new().route(
        "/v1/messages",
        post(move |headers: axum::http::HeaderMap| {
            let leaked_b = leaked_b.clone();
            async move {
                let mut seen = HashMap::new();
                for name in ["x-api-key", "authorization", "x-goog-api-key"] {
                    if let Some(v) = headers.get(name).and_then(|h| h.to_str().ok()) {
                        seen.insert(name.to_string(), v.to_string());
                    }
                }
                leaked_b.lock().push(seen);
                Json(json!({
                    "id": "m",
                    "type": "message",
                    "role": "assistant",
                    "model": "m",
                    "content": [{"type": "text", "text": "ok"}],
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 1, "output_tokens": 1}
                }))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(l_b, app_b).await });

    let redirect_target = format!("http://{addr_b}/v1/messages");
    let url_a = serve(Router::new().route(
        "/v1/messages",
        post(move || {
            let loc = redirect_target.clone();
            async move {
                (
                    StatusCode::TEMPORARY_REDIRECT,
                    [(header::LOCATION, loc)],
                    "",
                )
            }
        }),
    ))
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let cipher = SecretCipher::from_passphrase("f25-test-key");
    let store = GatewayStore::open(&boot, cipher).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "an_redir".into(),
                name: "an_redir".into(),
                preset: VendorPreset::Anthropic,
                format: ApiFormat::Anthropic,
                base_url: url_a,
                models: vec!["m".into()],
                ..ProviderConfig::default()
            },
            Some("sk-SECRET-DO-NOT-LEAK"),
        )
        .unwrap();
    let key = store
        .create_client_key(KeyProfile {
            name: "f25-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let state = AppState::new(boot, store, vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;

    let resp = reqwest::Client::new()
        .post(format!("{gw_url}/v1/messages"))
        .bearer_auth(&key)
        .json(&json!({
            "model": "an_redir/m",
            "max_tokens": 16,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_ne!(resp.status().as_u16(), 200);
    assert!(
        leaked.lock().is_empty(),
        "upstream redirect must not forward credentials to another host, saw: {:?}",
        *leaked.lock()
    );
}

#[tokio::test]
async fn f05_audio_transcription_rewrites_multipart_model_to_target() {
    use parking_lot::Mutex;

    let seen_bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = seen_bodies.clone();

    let upstream_url = serve(Router::new().route(
        "/v1/audio/transcriptions",
        post(move |body: Bytes| {
            let seen_clone = seen_clone.clone();
            async move {
                seen_clone.lock().push(body.to_vec());
                Json(json!({"text": "hello world", "duration": 2.0}))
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
                id: "stt_prov".into(),
                name: "stt_prov".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["whisper-real".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_route(RouteConfig {
            name: "stt".into(),
            targets: vec![RouteTarget {
                provider_id: "stt_prov".into(),
                model: "whisper-real".into(),
                ..RouteTarget::default()
            }],
            ..RouteConfig::default()
        })
        .unwrap();
    let key = store
        .create_client_key(KeyProfile {
            name: "stt-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let state = AppState::new(boot, store, vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;

    let mut mp = Vec::new();
    mp.extend_from_slice(
        b"--X\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nstt\r\n\
          --X\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\r\n",
    );
    mp.extend_from_slice(&[0x00, 0x01, 0xff, b'A', b'A', b'A', b'A']);
    mp.extend_from_slice(b"\r\n--X--\r\n");

    let resp = reqwest::Client::new()
        .post(format!("{gw_url}/v1/audio/transcriptions?model=stt"))
        .bearer_auth(&key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=X")
        .body(mp.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let captured = seen_bodies.lock().pop().unwrap();
    let captured_lossy = String::from_utf8_lossy(&captured);
    assert!(
        captured_lossy.contains("whisper-real"),
        "upstream multipart must contain rewritten target model `whisper-real`, got: {captured_lossy}"
    );
    assert!(
        !captured_lossy.contains("\r\n\r\nstt\r\n"),
        "upstream multipart must not contain route name `stt`: {captured_lossy}"
    );
    assert!(
        captured
            .windows(7)
            .any(|w| w == [0x00, 0x01, 0xff, b'A', b'A', b'A', b'A']),
        "binary audio payload must be preserved byte-for-byte"
    );

    // Also works when route name is provided only in multipart body (without ?model=)
    let resp2 = reqwest::Client::new()
        .post(format!("{gw_url}/v1/audio/transcriptions"))
        .bearer_auth(&key)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=X")
        .body(mp)
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status().as_u16(), 200);
    let captured2 = seen_bodies.lock().pop().unwrap();
    assert!(String::from_utf8_lossy(&captured2).contains("whisper-real"));
}

#[tokio::test]
async fn f17_media_endpoints_use_key_pool_failover_cooldown_disable_and_per_key_cost() {
    let upstream_url = serve(
        Router::new()
            .route(
                "/v1/embeddings",
                post(|headers: axum::http::HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("media-429") {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({"error": {"message": "rate limited"}})),
                        )
                            .into_response();
                    }
                    if auth.contains("media-401") {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": {"message": "invalid_api_key"}})),
                        )
                            .into_response();
                    }
                    Json(json!({
                        "object": "list",
                        "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2]}],
                        "model": "text-embedding-3-small",
                        "usage": {"prompt_tokens": 1000, "total_tokens": 1000}
                    }))
                    .into_response()
                }),
            )
            .route(
                "/v1/images/generations",
                post(|headers: axum::http::HeaderMap| async move {
                    let auth = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("media-429") {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            Json(json!({"error": {"message": "rate limited"}})),
                        )
                            .into_response();
                    }
                    if auth.contains("media-401") {
                        return (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": {"message": "invalid_api_key"}})),
                        )
                            .into_response();
                    }
                    Json(json!({"created": 1, "data": [{"b64_json": "AAAA"}]})).into_response()
                }),
            ),
    )
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f17-master")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "media_prov".into(),
                name: "media_prov".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                rotation: rrouter_core::Rotation::FillFirst,
                models: vec!["text-embedding-3-small".into(), "dall-e-3".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .import_bulk_provider_keys(
            "media_prov",
            "k429, sk-media-429-1111\nk401, sk-media-401-2222\nkok, sk-media-ok-3333\n",
            rrouter_store::BulkKeyImportOptions::default(),
        )
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "media_prov".into(),
            model: "text-embedding-3-small".into(),
            input_per_million: 1000.0,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "media_prov".into(),
            model: "dall-e-3".into(),
            image_per_unit: 0.05,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();

    let keys = store.list_provider_keys("media_prov");
    let k429_id = keys.iter().find(|k| k.label == "k429").unwrap().id.clone();
    let k401_id = keys.iter().find(|k| k.label == "k401").unwrap().id.clone();
    let kok_id = keys.iter().find(|k| k.label == "kok").unwrap().id.clone();

    let client_key = store
        .create_client_key(KeyProfile {
            name: "media-user".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;

    let emb_resp = reqwest::Client::new()
        .post(format!("{gw_url}/v1/embeddings"))
        .bearer_auth(&client_key)
        .json(&json!({"model": "media_prov/text-embedding-3-small", "input": "hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        emb_resp.status().as_u16(),
        200,
        "embeddings must fail over across provider keys on 429 and 401"
    );

    let img_resp = reqwest::Client::new()
        .post(format!("{gw_url}/v1/images/generations"))
        .bearer_auth(&client_key)
        .json(&json!({"model": "media_prov/dall-e-3", "prompt": "a cat"}))
        .send()
        .await
        .unwrap();
    assert_eq!(img_resp.status().as_u16(), 200);

    // k429 should be cooled down, k401 should be disabled, kok should have recorded USD spend & log provider_key_id
    let updated_keys = store.list_provider_keys("media_prov");
    assert_eq!(
        updated_keys
            .iter()
            .find(|k| k.id == k401_id)
            .unwrap()
            .status,
        rrouter_core::ProviderKeyStatus::Disabled,
        "401 invalid_api_key on media endpoint must disable key"
    );
    let statuses = state
        .routing
        .key_pools()
        .runtime_statuses(&store.snapshot(), "media_prov");
    assert!(
        statuses.get(&k429_id).is_some_and(|s| s.in_cooldown),
        "429 on media endpoint must put key in cooldown"
    );
    assert!(
        state.budget.provider_key_spend(&kok_id) >= 1.04,
        "provider key spend must include embeddings ($1.00) + image ($0.05), got {}",
        state.budget.provider_key_spend(&kok_id)
    );
    let live_logs = store.recent_live_logs();
    assert!(
        live_logs.iter().any(|l| l.endpoint == "/v1/embeddings"
            && l.provider_key_id.as_deref() == Some(kok_id.as_str())),
        "embeddings usage_log must record provider_key_id"
    );
}

#[tokio::test]
async fn f19_health_probes_do_not_consume_key_rpm_or_rotation_counters() {
    let upstream_url = serve(Router::new().route(
        "/v1/models",
        axum::routing::get(|| async { Json(json!({"data": [{"id": "gpt-4o"}]})) }),
    ))
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f19-master")).unwrap();
    let prov = store
        .upsert_provider(
            ProviderConfig {
                id: "probe_prov".into(),
                name: "probe_prov".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                rotation: rrouter_core::Rotation::RoundRobin,
                models: vec!["gpt-4o".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .import_bulk_provider_keys(
            "probe_prov",
            "k1, sk-probe-k1-1111\nk2, sk-probe-k2-2222\n",
            rrouter_store::BulkKeyImportOptions {
                rpm_limit: 2,
                ..rrouter_store::BulkKeyImportOptions::default()
            },
        )
        .unwrap();

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();

    // Run 5 health probes (exceeding total RPM=4 if probes consumed key RPM!)
    for _ in 0..5 {
        let st = state
            .routing
            .probe_provider_health(state.credentials.as_ref(), "probe_prov")
            .await
            .unwrap();
        assert!(st.healthy);
    }

    let snap = store.snapshot();
    let statuses = state
        .routing
        .key_pools()
        .runtime_statuses(&snap, "probe_prov");
    let total_picks: u64 = statuses.values().map(|s| s.total_picks).sum();
    assert_eq!(
        total_picks, 0,
        "health probes must not increment key pool total_picks, got {statuses:?}"
    );

    // All 4 RPM slots (2 keys * 2 rpm) must still be available for real requests
    let mut picked_ids = Vec::new();
    for _ in 0..4 {
        match state
            .routing
            .key_pools()
            .pick_key(&snap, &prov, &std::collections::HashSet::new())
        {
            rrouter_plugins::PickOutcome::Picked(pk) => picked_ids.push(pk.key_id),
            other => panic!("expected key still available after probes, got {other:?}"),
        }
    }
    assert_eq!(picked_ids.len(), 4);
}

#[tokio::test]
async fn f22_anthropic_default_max_tokens_emits_header_when_omitted() {
    let seen_max_tokens = Arc::new(parking_lot::Mutex::new(Vec::<Option<u64>>::new()));
    let seen_clone = seen_max_tokens.clone();

    let upstream_url = serve(Router::new().route(
        "/v1/messages",
        post(move |Json(body): Json<serde_json::Value>| {
            let seen = seen_clone.clone();
            async move {
                seen.lock()
                    .push(body.get("max_tokens").and_then(|v| v.as_u64()));
                if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
                    let sse = concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_s\",\"model\":\"claude-sonnet\",\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
                        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
                        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    );
                    (
                        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                        sse,
                    )
                        .into_response()
                } else {
                    Json(json!({
                        "id": "msg_f22",
                        "type": "message",
                        "role": "assistant",
                        "model": "claude-sonnet",
                        "content": [{"type": "text", "text": "ok"}],
                        "stop_reason": "end_turn",
                        "usage": {"input_tokens": 5, "output_tokens": 3}
                    }))
                    .into_response()
                }
            }
        }),
    ))
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allow_unauthenticated_local: true,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        default_anthropic_max_tokens: 8192,
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f22-master")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "anth".into(),
                name: "anth".into(),
                preset: VendorPreset::Anthropic,
                format: ApiFormat::Anthropic,
                base_url: upstream_url.clone(),
                models: vec!["claude-sonnet".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "anth_custom".into(),
                name: "anth_custom".into(),
                preset: VendorPreset::Anthropic,
                format: ApiFormat::Anthropic,
                base_url: upstream_url,
                models: vec!["claude-sonnet".into()],
                default_max_tokens: Some(12288),
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    let state = AppState::new(boot, store, vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;

    let client = reqwest::Client::new();

    // 1. Omitted max_tokens uses configurable global default (8192) and emits header
    let resp = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "anth/claude-sonnet",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        resp.headers()
            .get("x-rrouter-defaulted-max-tokens")
            .and_then(|v| v.to_str().ok()),
        Some("8192")
    );

    // 2. Provider-level default_max_tokens overrides global default (12288)
    let resp_custom = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "anth_custom/claude-sonnet",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_custom.status(), reqwest::StatusCode::OK);
    assert_eq!(
        resp_custom
            .headers()
            .get("x-rrouter-defaulted-max-tokens")
            .and_then(|v| v.to_str().ok()),
        Some("12288")
    );

    // 3. Streaming OpenAI->Anthropic without max_tokens also emits header
    let resp_stream = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "anth/claude-sonnet",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_stream.status(), reqwest::StatusCode::OK);
    assert_eq!(
        resp_stream
            .headers()
            .get("x-rrouter-defaulted-max-tokens")
            .and_then(|v| v.to_str().ok()),
        Some("8192")
    );
    let _ = resp_stream.text().await.unwrap();

    // 4. Explicit max_tokens passes through with NO defaulted header
    let resp_explicit = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "anth/claude-sonnet",
            "max_tokens": 256,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_explicit.status(), reqwest::StatusCode::OK);
    assert!(resp_explicit
        .headers()
        .get("x-rrouter-defaulted-max-tokens")
        .is_none());

    assert_eq!(
        *seen_max_tokens.lock(),
        vec![Some(8192), Some(12288), Some(8192), Some(256)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn f08_healthz_and_admin_me_stay_fast_during_heavy_usage_query() {
    let db_path = std::env::temp_dir().join(format!("rrouter-f08-{}.db", uuid::Uuid::new_v4()));
    let db_str = db_path.to_string_lossy().to_string();

    let boot = BootConfig {
        db_path: db_str.clone(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f08-master")).unwrap();
    let (session_token, _session) = store.create_admin_session("admin", 24).unwrap();

    // Seed enough usage_log rows so a 30-day summary scan takes noticeable time (>250ms)
    {
        let mut conn = rusqlite::Connection::open(&db_str).unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO usage_log (
                        id, timestamp, key_id, key_name, client_format, endpoint, route,
                        provider_id, model, status_code, outcome, attempts, latency_ms, ttfb_ms,
                        input_tokens, output_tokens, cached_input_tokens, reasoning_tokens,
                        estimated_cost_usd, vision_adapter_used, session_id, error_code,
                        provider_key_id, cache_write_input_tokens
                     ) VALUES (
                        ?1, ?2, 'kid', 'k', 'openai_chat', '/v1/chat/completions', 'r',
                        'p', 'm', 200, 'ok', 1, 100, 50, 10, 10, 0, 0, 0.001, 0, NULL, NULL, NULL, 0
                     )",
                )
                .unwrap();
            let base = chrono::Utc::now();
            for i in 0..350_000i64 {
                let ts = (base - chrono::Duration::seconds(i % 2_000_000)).to_rfc3339();
                stmt.execute(rusqlite::params![format!("row-{i}"), ts])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }

    let state = AppState::new(boot, store, vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let client = reqwest::Client::new();
    let cookie = format!("rrouter_session={session_token}");

    // Kick off heavy 30-day summary query
    let c_sum = client.clone();
    let u_sum = format!("{gw_url}/admin/api/summary?since_hours=720");
    let ck_sum = cookie.clone();
    let sum_task = tokio::spawn(async move {
        let resp = c_sum
            .get(&u_sum)
            .header(header::COOKIE, ck_sum)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
    });

    // Give summary query a head start so it is actively scanning SQLite
    tokio::time::sleep(Duration::from_millis(25)).await;

    // Fire /admin/api/me concurrently, then immediately probe /healthz
    let c_me = client.clone();
    let u_me = format!("{gw_url}/admin/api/me");
    let ck_me = cookie.clone();
    let me_task = tokio::spawn(async move {
        let t0 = std::time::Instant::now();
        let resp = c_me
            .get(&u_me)
            .header(header::COOKIE, ck_me)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::OK);
        t0.elapsed()
    });

    tokio::time::sleep(Duration::from_millis(15)).await;

    let t0 = std::time::Instant::now();
    let health = client
        .get(format!("{gw_url}/healthz"))
        .send()
        .await
        .unwrap();
    let health_elapsed = t0.elapsed();
    assert_eq!(health.status(), reqwest::StatusCode::OK);

    let me_elapsed = me_task.await.unwrap();
    sum_task.await.unwrap();

    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{db_str}{suffix}"));
    }

    assert!(
        health_elapsed < Duration::from_millis(100),
        "/healthz stalled for {:?} during heavy summary query",
        health_elapsed
    );
    assert!(
        me_elapsed < Duration::from_millis(100),
        "/admin/api/me stalled for {:?} during heavy summary query",
        me_elapsed
    );
}

#[tokio::test]
async fn f21_prometheus_metrics_use_in_memory_monotonic_counters_and_valid_exposition_format() {
    let upstream_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "chatcmpl-f20",
                "object": "chat.completion",
                "model": "gpt-f20",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20}
            }))
        }),
    ))
    .await;
    let boot = BootConfig {
        db_path: ":memory:".into(),
        allow_unauthenticated_local: true,
        metrics_public: true,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f21-master")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "p_m".into(),
                name: "p_m".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["gpt-m".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();

    // Insert a historical DB row directly via record_log_sync (simulating pre-existing SQLite data
    // from an earlier run that would previously be scanned by a 30-day aggregate SQL query on scrape)
    let mut old_entry = rrouter_core::RequestLogEntry {
        id: "hist-1".into(),
        timestamp: chrono::Utc::now() - chrono::Duration::days(5),
        key_id: None,
        key_name: "hist".into(),
        client_format: ApiFormat::OpenAiChat,
        endpoint: "/v1/chat/completions".into(),
        route: "r".into(),
        provider_id: "p_m".into(),
        model: "gpt-m".into(),
        status_code: 200,
        outcome: rrouter_core::RequestOutcome::Ok,
        attempts: 1,
        latency_ms: 10,
        ttfb_ms: Some(5),
        input_tokens: Some(999),
        output_tokens: Some(888),
        cached_input_tokens: Some(0),
        cache_write_input_tokens: Some(0),
        reasoning_tokens: Some(0),
        estimated_cost_usd: Some(12.34),
        vision_adapter_used: false,
        session_id: None,
        error_code: None,
        provider_key_id: None,
    };
    store.record_log_sync(&old_entry).unwrap();
    old_entry.id = "hist-expired".into();
    old_entry.timestamp = chrono::Utc::now() - chrono::Duration::days(120);
    store.record_log_sync(&old_entry).unwrap();

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let client = reqwest::Client::new();

    // Scrape before any live request: in-memory counters must start at 0 (no 30d DB scan!)
    let body0 = client
        .get(format!("{gw_url}/metrics"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body0.contains("rrouter_requests_total{outcome=\"ok\"} 0\n"),
        "expected monotonic in-memory counter starting at 0 without scanning historical SQLite rows; got:\n{body0}"
    );
    assert!(
        !body0.contains("rolling 30d window"),
        "metrics HELP should not describe counters as a rolling 30d window:\n{body0}"
    );

    // Send 1 live request
    let resp = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "p_m/gpt-m",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(50)).await;

    // Prune DB logs and verify counters remain monotonic and never drop
    let _ = store.prune_old_logs();
    let body1 = client
        .get(format!("{gw_url}/metrics"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body1.contains("rrouter_requests_total{outcome=\"ok\"} 1\n"),
        "expected in-memory counter to increment to 1:\n{body1}"
    );

    // Validate Prometheus exposition format: every emitted metric name must have a single # HELP and # TYPE,
    // all *_total metrics must be declared as `counter`, and metric families must not be interleaved.
    let mut declared_types: HashMap<String, String> = HashMap::new();
    let mut declared_helps: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut finished_families: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut current_family: Option<String> = None;

    for line in body1.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("# HELP ") {
            let name = rest.split_whitespace().next().unwrap().to_string();
            assert!(
                declared_helps.insert(name.clone()),
                "duplicate # HELP for {name}"
            );
            continue;
        }
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let mut parts = rest.split_whitespace();
            let name = parts.next().unwrap().to_string();
            let kind = parts.next().unwrap().to_string();
            assert!(
                kind == "counter" || kind == "gauge",
                "unexpected Prometheus TYPE `{kind}` for `{name}`"
            );
            if name.ends_with("_total") {
                assert_eq!(
                    kind, "counter",
                    "metric `{name}` ending in _total must have TYPE counter"
                );
            }
            assert!(
                declared_types.insert(name.clone(), kind).is_none(),
                "duplicate # TYPE for {name}"
            );
            continue;
        }
        let sample_name = line
            .split(|c: char| c == '{' || c.is_whitespace())
            .next()
            .unwrap()
            .to_string();
        assert!(
            declared_types.contains_key(&sample_name),
            "metric `{sample_name}` emitted without # TYPE header:\n{body1}"
        );
        assert!(
            declared_helps.contains(&sample_name),
            "metric `{sample_name}` emitted without # HELP header:\n{body1}"
        );
        if current_family.as_deref() != Some(sample_name.as_str()) {
            if let Some(prev) = current_family.replace(sample_name.clone()) {
                finished_families.insert(prev);
            }
            assert!(
                !finished_families.contains(&sample_name),
                "metric family `{sample_name}` was interleaved across non-contiguous blocks:\n{body1}"
            );
        }
    }
}

#[tokio::test]
async fn f20_alerts_dedupe_rate_limit_storm_and_detect_budget_exceeded_by_typed_fault() {
    let delivered: Arc<parking_lot::Mutex<Vec<Value>>> =
        Arc::new(parking_lot::Mutex::new(Vec::new()));
    let delivered_hook = delivered.clone();
    let webhook_url = serve(Router::new().route(
        "/hook",
        post(move |Json(ev): Json<Value>| {
            let d = delivered_hook.clone();
            async move {
                d.lock().push(ev);
                StatusCode::OK
            }
        }),
    ))
    .await;

    let upstream_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            Json(json!({
                "id": "chatcmpl-f20",
                "object": "chat.completion",
                "model": "gpt-f20",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 10, "completion_tokens": 10, "total_tokens": 20}
            }))
        }),
    ))
    .await;
    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        allowed_webhook_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f20-master")).unwrap();
    store
        .set_alert_config(rrouter_store::AlertConfig {
            webhook_url: Some(format!("{webhook_url}/hook")),
            telegram_bot_token: None,
            telegram_chat_id: None,
            on_key_disabled: true,
            on_budget_warning: true,
            on_provider_unhealthy: true,
        })
        .unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "p_f20".into(),
                name: "p_f20".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["gpt-f20".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    let token_limited_key = store
        .create_client_key(KeyProfile {
            name: "tok-cap".into(),
            daily_token_limit: Some(5),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let client = reqwest::Client::new();

    // 1. Trigger daily_token_limit exhaustion (message says "daily token limit", NOT "budget limit")
    // Request 1 succeeds (uses ~15 tokens > 5), Request 2 hits daily_token_limit (429).
    let r1 = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&token_limited_key)
        .json(&json!({
            "model": "p_f20/gpt-f20",
            "max_tokens": 2,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), reqwest::StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(50)).await;

    let r2 = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&token_limited_key)
        .json(&json!({
            "model": "p_f20/gpt-f20",
            "max_tokens": 2,
            "messages": [{"role": "user", "content": "hi again"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), reqwest::StatusCode::TOO_MANY_REQUESTS);

    // Wait briefly for webhook delivery
    tokio::time::sleep(Duration::from_millis(150)).await;
    {
        let evs = delivered.lock();
        assert!(
            evs.iter().any(|e| e["event"] == "budget_exceeded"),
            "daily_token_limit exhaustion must trigger budget_exceeded alert via typed Fault; got: {:?}",
            *evs
        );
    }

    // 2. Storm test: emit 1,000 alert events rapidly -> dedupe + rate limit must cap deliveries <= 25
    delivered.lock().clear();
    for i in 0..500 {
        state.alerts.emit(
            "provider_failure",
            "error",
            format!("Route `r` failed: timeout #{i}"),
        );
    }
    for i in 0..500 {
        state.alerts.emit(
            format!("budget_warning_key_{i}"),
            "warning",
            format!("key-{i} at 90%"),
        );
    }
    tokio::time::sleep(Duration::from_millis(250)).await;
    let total_sent = delivered.lock().len();
    assert!(
        total_sent <= 25,
        "1,000 alert events must be deduped & rate-limited to <= 25 notifications, got {total_sent}"
    );
}

#[tokio::test]
async fn budget_aborted_non_stream_and_early_stream_release_reservation_and_bill_disconnect() {
    use tokio::sync::Notify;

    let hit_nonstream = Arc::new(Notify::new());
    let hit_stream = Arc::new(Notify::new());
    let hn = hit_nonstream.clone();
    let hs = hit_stream.clone();

    let upstream = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let hn = hn.clone();
            let hs = hs.clone();
            async move {
                let model = body["model"].as_str().unwrap_or("");
                match model {
                    "slow-nonstream" => {
                        hn.notify_waiters();
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        Json(json!({
                            "id": "chatcmpl-slow",
                            "object": "chat.completion",
                            "model": "slow-nonstream",
                            "choices": [{"index": 0, "message": {"role": "assistant", "content": "late"}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 5, "completion_tokens": 5, "total_tokens": 10}
                        }))
                        .into_response()
                    }
                    "slow-first-byte" => {
                        hs.notify_waiters();
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        let done = "data: {\"id\":\"c1\",\"choices\":[{\"delta\":{\"content\":\"late\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                        sse(vec![done.as_bytes().to_vec()])
                    }
                    _ => Json(json!({
                        "id": "chatcmpl-fast",
                        "object": "chat.completion",
                        "model": "fast",
                        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
                        "usage": {"prompt_tokens": 2, "completion_tokens": 2, "total_tokens": 4}
                    }))
                    .into_response(),
                }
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
                id: "p_abort".into(),
                name: "p_abort".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream,
                models: vec![
                    "slow-nonstream".into(),
                    "slow-first-byte".into(),
                    "fast".into(),
                ],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    for m in ["slow-nonstream", "slow-first-byte", "fast"] {
        store
            .upsert_price(rrouter_core::ModelPrice {
                provider_id: "p_abort".into(),
                model: m.into(),
                input_per_million: 100.0,
                output_per_million: 200.0,
                ..rrouter_core::ModelPrice::default()
            })
            .unwrap();
    }

    let key_nonstream = store
        .create_client_key(KeyProfile {
            name: "abort-nonstream-key".into(),
            daily_token_limit: Some(100),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let key_stream = store
        .create_client_key(KeyProfile {
            name: "abort-stream-key".into(),
            daily_token_limit: Some(100),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let client = reqwest::Client::new();

    // 1. Non-stream request reaches upstream, then client aborts before response arrives
    {
        let notified = hit_nonstream.notified();
        let req_fut = client
            .post(format!("{gw_url}/v1/chat/completions"))
            .bearer_auth(&key_nonstream)
            .json(&json!({
                "model": "p_abort/slow-nonstream",
                "max_tokens": 90,
                "messages": [{"role": "user", "content": "hello world"}]
            }))
            .send();
        let handle = tokio::spawn(req_fut);
        tokio::time::timeout(Duration::from_secs(2), notified)
            .await
            .expect("upstream must receive non-stream request");
        handle.abort();
        let _ = handle.await;
    }

    // Wait briefly for server to observe disconnect & finalize
    let mut nonstream_log = None;
    for _ in 0..40 {
        if let Some(entry) = store
            .recent_live_logs()
            .into_iter()
            .find(|e| e.key_name == "abort-nonstream-key")
        {
            nonstream_log = Some(entry);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Follow-up request on the 100-token key MUST succeed (not stuck at 429!)
    let after_nonstream = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_nonstream)
        .json(&json!({
            "model": "p_abort/fast",
            "max_tokens": 20,
            "messages": [{"role": "user", "content": "ok"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        after_nonstream.status(),
        reqwest::StatusCode::OK,
        "aborted non-stream request must release reservation instead of sticking key at 429"
    );

    let ns_entry =
        nonstream_log.expect("aborted non-stream request reaching upstream must be logged");
    assert_eq!(ns_entry.outcome.as_str(), "client_disconnect");
    assert!(ns_entry.input_tokens.unwrap_or(0) > 0);
    assert!(ns_entry.estimated_cost_usd.unwrap_or(0.0) > 0.0);

    // 2. Stream request reaches upstream, then client aborts BEFORE first byte arrives
    {
        let notified = hit_stream.notified();
        let req_fut = client
            .post(format!("{gw_url}/v1/chat/completions"))
            .bearer_auth(&key_stream)
            .json(&json!({
                "model": "p_abort/slow-first-byte",
                "stream": true,
                "max_tokens": 90,
                "messages": [{"role": "user", "content": "hello stream"}]
            }))
            .send();
        let handle = tokio::spawn(req_fut);
        tokio::time::timeout(Duration::from_secs(2), notified)
            .await
            .expect("upstream must receive stream request");
        handle.abort();
        let _ = handle.await;
    }

    let mut stream_log = None;
    for _ in 0..40 {
        if let Some(entry) = store
            .recent_live_logs()
            .into_iter()
            .find(|e| e.key_name == "abort-stream-key")
        {
            stream_log = Some(entry);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let after_stream = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_stream)
        .json(&json!({
            "model": "p_abort/fast",
            "max_tokens": 20,
            "messages": [{"role": "user", "content": "ok"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        after_stream.status(),
        reqwest::StatusCode::OK,
        "stream aborted before first byte must release reservation instead of sticking key at 429"
    );

    let st_entry = stream_log.expect("early-aborted stream reaching upstream must be logged");
    assert_eq!(st_entry.outcome.as_str(), "client_disconnect");
    assert!(st_entry.input_tokens.unwrap_or(0) > 0);
    assert!(st_entry.estimated_cost_usd.unwrap_or(0.0) > 0.0);
}

#[tokio::test]
async fn f25_media_download_follows_redirect_without_auth_headers_and_validates_ssrf_hops() {
    use axum::routing::get;
    use parking_lot::Mutex;

    // 1. Allowlisted CDN host (127.0.0.2) that records headers
    let cdn_headers: Arc<Mutex<Vec<HashMap<String, String>>>> = Arc::new(Mutex::new(Vec::new()));
    let cdn_h = cdn_headers.clone();
    let l_cdn = tokio::net::TcpListener::bind("127.0.0.2:0").await.unwrap();
    let cdn_addr = l_cdn.local_addr().unwrap();
    let cdn_app = Router::new().route(
        "/cdn/video.mp4",
        get(move |headers: axum::http::HeaderMap| {
            let cdn_h = cdn_h.clone();
            async move {
                let mut seen = HashMap::new();
                for (k, v) in headers.iter() {
                    if let Ok(s) = v.to_str() {
                        seen.insert(k.as_str().to_ascii_lowercase(), s.to_string());
                    }
                }
                cdn_h.lock().push(seen);
                (
                    [(header::CONTENT_TYPE, "video/mp4")],
                    Bytes::from_static(b"MP4DATA"),
                )
            }
        }),
    );
    tokio::spawn(async move { axum::serve(l_cdn, cdn_app).await });

    // 2. Non-allowlisted internal host (127.0.0.3) that MUST NOT be reached via redirect
    let ssrf_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ssrf_hits_clone = ssrf_hits.clone();
    let l_ssrf = tokio::net::TcpListener::bind("127.0.0.3:0").await.unwrap();
    let ssrf_addr = l_ssrf.local_addr().unwrap();
    let ssrf_app = Router::new().route(
        "/secret",
        get(move || {
            let hits = ssrf_hits_clone.clone();
            async move {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                "INTERNAL_SECRET"
            }
        }),
    );
    tokio::spawn(async move { axum::serve(l_ssrf, ssrf_app).await });

    // 3. Provider API on 127.0.0.1 redirecting video content to CDN or SSRF target
    let cdn_url = format!("http://{cdn_addr}/cdn/video.mp4");
    let ssrf_url = format!("http://{ssrf_addr}/secret");
    let prov_url = serve(
        Router::new()
            .route(
                "/v1/videos",
                post(|Json(body): Json<Value>| async move {
                    let prompt = body["prompt"].as_str().unwrap_or("");
                    let id = if prompt.contains("ssrf") {
                        "vid_ssrf"
                    } else {
                        "vid_ok"
                    };
                    Json(json!({"id": id, "status": "completed"}))
                }),
            )
            .route(
                "/v1/videos/vid_ok/content",
                get(move |headers: axum::http::HeaderMap| {
                    let loc = cdn_url.clone();
                    async move {
                        assert!(
                            headers.contains_key("authorization"),
                            "provider API hop must receive provider auth header"
                        );
                        (StatusCode::FOUND, [(header::LOCATION, loc)], "")
                    }
                }),
            )
            .route(
                "/v1/videos/vid_ssrf/content",
                get(move || {
                    let loc = ssrf_url.clone();
                    async move { (StatusCode::FOUND, [(header::LOCATION, loc)], "") }
                }),
            ),
    )
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        // Allowlist 127.0.0.1 (provider) and 127.0.0.2 (CDN), but NOT 127.0.0.3 (SSRF target)
        allowed_base_url_hosts: vec!["127.0.0.1".into(), "127.0.0.2".into()],
        ..BootConfig::default()
    };
    let store =
        GatewayStore::open(&boot, SecretCipher::from_passphrase("f25-media-test-key")).unwrap();
    let mut extra = HashMap::new();
    extra.insert("x-custom-secret".into(), "top-secret".into());
    store
        .upsert_provider(
            ProviderConfig {
                id: "p_vid".into(),
                name: "p_vid".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: prov_url,
                extra_headers: extra,
                models: vec!["sora".into()],
                ..ProviderConfig::default()
            },
            Some("sk-MEDIA-SECRET-DO-NOT-LEAK"),
        )
        .unwrap();
    let key = store
        .create_client_key(KeyProfile {
            name: "f25-media-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let state = AppState::new(boot, store, vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let client = reqwest::Client::new();

    // Create ok video job & download redirected content
    let c_ok = client
        .post(format!("{gw_url}/v1/videos"))
        .bearer_auth(&key)
        .json(&json!({"model": "p_vid/sora", "prompt": "a sunset"}))
        .send()
        .await
        .unwrap();
    assert_eq!(c_ok.status(), reqwest::StatusCode::OK);
    let ok_job: Value = c_ok.json().await.unwrap();
    let ok_id = ok_job["id"].as_str().unwrap();

    let dl = client
        .get(format!("{gw_url}/v1/videos/{ok_id}/content"))
        .bearer_auth(&key)
        .send()
        .await
        .unwrap();
    assert_eq!(
        dl.status(),
        reqwest::StatusCode::OK,
        "media binary download must follow safe 302 redirect to CDN"
    );
    assert_eq!(dl.bytes().await.unwrap().as_ref(), b"MP4DATA");

    let seen_cdn = cdn_headers.lock().clone();
    assert_eq!(seen_cdn.len(), 1);
    for forbidden in [
        "authorization",
        "x-api-key",
        "x-goog-api-key",
        "x-custom-secret",
        "cookie",
    ] {
        assert!(
            !seen_cdn[0].contains_key(forbidden),
            "redirect hop leaked sensitive header `{forbidden}`: {:?}",
            seen_cdn[0]
        );
    }

    // Create ssrf video job & verify redirect to non-allowlisted 127.0.0.3 is blocked
    let c_ssrf = client
        .post(format!("{gw_url}/v1/videos"))
        .bearer_auth(&key)
        .json(&json!({"model": "p_vid/sora", "prompt": "ssrf test"}))
        .send()
        .await
        .unwrap();
    assert_eq!(c_ssrf.status(), reqwest::StatusCode::OK);
    let ssrf_job: Value = c_ssrf.json().await.unwrap();
    let ssrf_id = ssrf_job["id"].as_str().unwrap();

    let dl_ssrf = client
        .get(format!("{gw_url}/v1/videos/{ssrf_id}/content"))
        .bearer_auth(&key)
        .send()
        .await
        .unwrap();
    assert_ne!(
        dl_ssrf.status(),
        reqwest::StatusCode::OK,
        "media redirect to non-allowlisted internal IP must be blocked"
    );
    assert_eq!(
        ssrf_hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "SSRF redirect target must never be contacted"
    );
}

#[tokio::test]
async fn vision_adapter_translates_tool_result_images_with_cache_fallback_and_billing() {
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let vision_hits = Arc::new(AtomicUsize::new(0));
    let vh = vision_hits.clone();
    let seen_text_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let stb = seen_text_bodies.clone();

    let vis_fail_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "vision down") }),
    ))
    .await;

    let vis_ok_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let vh = vh.clone();
            async move {
                vh.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "id": "vis-1",
                    "object": "chat.completion",
                    "model": "v-ok",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "Screenshot showing HTTP 502 error dialog"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 40, "completion_tokens": 10, "total_tokens": 50}
                }))
            }
        }),
    ))
    .await;

    let text_only_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let stb = stb.clone();
            async move {
                stb.lock().push(body);
                Json(json!({
                    "id": "txt-1",
                    "object": "chat.completion",
                    "model": "t-only",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "Diagnosed 502"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25}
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

    for (id, url, model) in [
        ("vis_fail", vis_fail_url, "v-fail"),
        ("vis_ok", vis_ok_url, "v-ok"),
        ("text_only", text_only_url, "t-only"),
    ] {
        store
            .upsert_provider(
                ProviderConfig {
                    id: id.into(),
                    name: id.into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: url,
                    models: vec![model.into()],
                    ..ProviderConfig::default()
                },
                None,
            )
            .unwrap();
    }
    store
        .upsert_model_flags(rrouter_core::ModelFlags {
            provider_id: "text_only".into(),
            model: "t-only".into(),
            supports_vision: false,
            supports_tools: true,
            supports_reasoning: false,
            free_tier_data_policy: false,
        })
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "vis_ok".into(),
            model: "v-ok".into(),
            input_per_million: 100.0,
            output_per_million: 200.0,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_route(RouteConfig {
            name: "tool-vision-route".into(),
            targets: vec![RouteTarget {
                provider_id: "text_only".into(),
                model: "t-only".into(),
                ..RouteTarget::default()
            }],
            vision_adapter: VisionAdapterConfig {
                enabled: true,
                mode: rrouter_core::VisionMode::Describe,
                vision_targets: vec![
                    RouteTarget {
                        provider_id: "vis_fail".into(),
                        model: "v-fail".into(),
                        ..RouteTarget::default()
                    },
                    RouteTarget {
                        provider_id: "vis_ok".into(),
                        model: "v-ok".into(),
                        ..RouteTarget::default()
                    },
                ],
                cache_ttl_secs: 3600,
                custom_prompt: None,
            },
            ..RouteConfig::default()
        })
        .unwrap();

    let created = store
        .create_client_key(KeyProfile {
            name: "tool-vision-key".into(),
            ..KeyProfile::default()
        })
        .unwrap();
    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let client = reqwest::Client::new();

    // Anthropic /v1/messages request with an image embedded inside a tool_result block
    let req_body = json!({
        "model": "tool-vision-route",
        "max_tokens": 64,
        "messages": [
            {
                "role": "assistant",
                "content": [
                    {"type": "tool_use", "id": "tu_1", "name": "take_screenshot", "input": {}}
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "tu_1",
                        "content": [
                            {"type": "text", "text": "Captured screen:"},
                            {
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": "image/png",
                                    "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
                                }
                            }
                        ]
                    }
                ]
            }
        ]
    });

    // 1st call: falls back vis_fail -> vis_ok, translates ToolResult.images, bills vision usage
    let r1 = client
        .post(format!("{gw_url}/v1/messages"))
        .header("x-api-key", &created.raw_key)
        .header("anthropic-version", "2023-06-01")
        .json(&req_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), reqwest::StatusCode::OK);
    assert_eq!(
        vision_hits.load(Ordering::SeqCst),
        1,
        "vision adapter must invoke fallback target for ToolResult.images"
    );

    let forwarded = seen_text_bodies.lock().clone();
    assert_eq!(forwarded.len(), 1);
    let serialized = serde_json::to_string(&forwarded[0]).unwrap();
    assert!(
        serialized.contains("Screenshot showing HTTP 502 error dialog"),
        "translated image description must be injected into tool_result content; got: {serialized}"
    );
    assert!(
        !serialized.contains("iVBORw0KGgo"),
        "raw base64 image must be stripped from tool_result after vision adaptation"
    );

    // Check F-16 billing for vision sub-call
    tokio::time::sleep(Duration::from_millis(50)).await;
    let statuses = state.budget.client_budget_statuses(&store.snapshot());
    let key_status = statuses
        .iter()
        .find(|s| s.key_name == "tool-vision-key")
        .unwrap();
    assert!(
        key_status.daily_tokens_used >= 75,
        "client budget must include both vision sub-call (50) and text model (25) tokens, got {}",
        key_status.daily_tokens_used
    );
    assert!(
        key_status.daily_spent_usd > 0.0,
        "vision sub-call USD cost must be billed to client key"
    );

    // 2nd identical call: must hit vision cache (vis_ok hit count remains 1)
    let r2 = client
        .post(format!("{gw_url}/v1/messages"))
        .header("x-api-key", &created.raw_key)
        .header("anthropic-version", "2023-06-01")
        .json(&req_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), reqwest::StatusCode::OK);
    assert_eq!(
        vision_hits.load(Ordering::SeqCst),
        1,
        "second ToolResult image call must hit vision cache instead of re-calling vision provider"
    );
}

#[tokio::test]
async fn healthz_reports_v07_workspace_version() {
    let gw = gateway().await;
    let resp = gw
        .http
        .get(format!("{}/healthz", gw.url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["version"].as_str(), Some("0.7.0"));
    assert_eq!(body["version"].as_str(), Some(env!("CARGO_PKG_VERSION")));
}

#[tokio::test]
async fn carbon_f01_public_bind_allows_first_boot_and_all_expired_keys_while_failing_closed_on_client_api(
) {
    use rrouter_server::auth::{authenticate_client, enforce_public_bind_policy};

    let boot = BootConfig {
        bind: "0.0.0.0:8080".into(),
        db_path: ":memory:".into(),
        allow_unauthenticated_local: true, // even if true, public bind must fail-closed on /v1/*
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();

    // 1. Fresh DB (0 active keys): public bind must NOT crash-loop
    assert!(
        enforce_public_bind_policy(&boot, &store).is_ok(),
        "public bind with 0 keys must warn instead of returning fatal startup error"
    );
    // Client API remains fail-closed (401)
    let auth_err = authenticate_client(&boot, &store, &axum::http::HeaderMap::new(), None)
        .expect_err("unauthenticated request on public bind must fail closed");
    assert_eq!(auth_err.status, StatusCode::UNAUTHORIZED);

    // 2. All client keys expired: active_key_count == 0, boot still succeeds, expired key returns 401
    let expired = store
        .create_client_key(KeyProfile {
            name: "expired-only".into(),
            expires_at: Some(chrono::Utc::now() - chrono::Duration::hours(1)),
            ..KeyProfile::default()
        })
        .unwrap();
    assert_eq!(store.snapshot().active_key_count, 0);
    assert!(
        enforce_public_bind_policy(&boot, &store).is_ok(),
        "public bind with all keys expired must not crash-loop on restart"
    );
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", expired.raw_key).parse().unwrap(),
    );
    let exp_err = authenticate_client(&boot, &store, &headers, None)
        .expect_err("expired client key must be rejected");
    assert_eq!(exp_err.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn carbon_f05_webhook_otlp_ssrf_and_telegram_token_validation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let local_sink_hits = Arc::new(AtomicUsize::new(0));
    let sink_hits_c = local_sink_hits.clone();
    let local_sink = serve(Router::new().route(
        "/v1/traces",
        post(move || {
            let c = sink_hits_c.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        }),
    ))
    .await;

    // Local provider host 127.0.0.1 is allowlisted for Ollama/vLLM, but NOT for webhooks/OTLP!
    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        otlp_endpoint: Some(local_sink.clone()),
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f05-master")).unwrap();

    // 1. Webhook to 127.0.0.1 must be REJECTED even when 127.0.0.1 is in allowed_base_url_hosts
    let err_local = store.set_alert_config(rrouter_store::AlertConfig {
        webhook_url: Some(format!("{local_sink}/hook")),
        ..Default::default()
    });
    assert!(
        err_local.is_err(),
        "webhook_url to 127.0.0.1 must be rejected when not in allowed_webhook_hosts"
    );

    // 2. Plaintext http://, embedded credentials, Oracle metadata 192.0.0.192, AWS metadata must be rejected
    for bad_url in [
        "http://hooks.example.com/alert",
        "https://user:pass@hooks.example.com/alert",
        "https://192.0.0.192/opc/v2/instance/",
        "https://169.254.169.254/latest/meta-data/",
    ] {
        let res = store.set_alert_config(rrouter_store::AlertConfig {
            webhook_url: Some(bad_url.into()),
            ..Default::default()
        });
        assert!(
            res.is_err(),
            "webhook_url `{bad_url}` must be rejected by strict SSRF validation"
        );
    }

    // 3. Invalid telegram_bot_token (path traversal / query injection) must be rejected
    for bad_tok in [
        "123456:abc/../../sendMessage?x=1",
        "notanumber:token",
        "123456:has space",
        "123456:",
    ] {
        let res = store.set_alert_config(rrouter_store::AlertConfig {
            telegram_bot_token: Some(bad_tok.into()),
            telegram_chat_id: Some("100".into()),
            ..Default::default()
        });
        assert!(
            res.is_err(),
            "malformed telegram_bot_token `{bad_tok}` must be rejected"
        );
    }

    // 4. Valid HTTPS webhook and valid telegram_bot_token succeed
    let ok = store.set_alert_config(rrouter_store::AlertConfig {
        webhook_url: Some("https://hooks.example.com/alert".into()),
        telegram_bot_token: Some("123456789:AAH_valid-token_09".into()),
        telegram_chat_id: Some("100".into()),
        ..Default::default()
    });
    assert!(
        ok.is_ok(),
        "valid webhook + telegram token should succeed: {ok:?}"
    );

    // 5. OTLP endpoint on 127.0.0.1 must NOT export when 127.0.0.1 is not in allowed_webhook_hosts
    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let _ = reqwest::Client::new()
        .get(format!("{gw_url}/healthz"))
        .send()
        .await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        local_sink_hits.load(Ordering::SeqCst),
        0,
        "OTLP exporter must not send spans to unallowlisted 127.0.0.1 endpoint"
    );
}

#[tokio::test]
async fn carbon_f04_blocks_gemini_and_video_path_query_injection() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let forbidden_hits = Arc::new(AtomicUsize::new(0));
    let fh_c = forbidden_hits.clone();
    let upstream_url = serve(
        Router::new()
            .route(
                "/v1beta/files",
                post(move || {
                    let c = fh_c.clone();
                    async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        Json(json!({"leaked": true}))
                    }
                }),
            )
            .route(
                "/v1/videos",
                post(|| async {
                    Json(json!({
                        "id": "../../admin/secret?x=1",
                        "status": "queued"
                    }))
                }),
            ),
    )
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f04-master")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "gem".into(),
                name: "Gemini Mock".into(),
                preset: VendorPreset::Gemini,
                format: ApiFormat::Gemini,
                base_url: upstream_url.clone(),
                models: vec!["gemini-2.5-flash".into()],
                ..ProviderConfig::default()
            },
            Some("sk-gemini-secret"),
        )
        .unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "vid".into(),
                name: "Video Mock".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["sora-2".into()],
                ..ProviderConfig::default()
            },
            Some("sk-video-secret"),
        )
        .unwrap();
    let key = store
        .create_client_key(KeyProfile {
            name: "f04-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let http = reqwest::Client::new();

    // 1. Gemini direct provider/model path traversal & query injection via /v1/chat/completions
    for bad_model in [
        "gem/../files?foo=bar#",
        "gem/gemini-2.5-flash?alt=json#",
        "gem/gemini-2.5-flash:delete",
        "gem/foo/bar",
    ] {
        let r = http
            .post(format!("{gw_url}/v1/chat/completions"))
            .bearer_auth(&key)
            .json(&json!({
                "model": bad_model,
                "messages": [{"role": "user", "content": "hi"}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status().as_u16(),
            400,
            "malicious Gemini model `{bad_model}` must be rejected with 400"
        );
    }

    // 2. Gemini /v1beta/models/{model}:{action} non-whitelisted action must be rejected with 400
    let bad_act = http
        .post(format!(
            "{gw_url}/v1beta/models/gem/gemini-2.5-flash:batchEmbedContents"
        ))
        .header("x-goog-api-key", &key)
        .json(&json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad_act.status().as_u16(),
        400,
        "non-whitelisted Gemini :action must be rejected with 400"
    );

    // 3. Video upstream returning path-traversal upstream_job_id must be rejected (not stored/used)
    let bad_vid = http
        .post(format!("{gw_url}/v1/videos"))
        .bearer_auth(&key)
        .json(&json!({"model": "vid/sora-2", "prompt": "cat"}))
        .send()
        .await
        .unwrap();
    assert!(
        bad_vid.status().as_u16() >= 400,
        "video create must reject malicious upstream_job_id containing path traversal, got {}",
        bad_vid.status()
    );

    assert_eq!(
        forbidden_hits.load(Ordering::SeqCst),
        0,
        "no request should reach injected upstream path"
    );
}

#[tokio::test]
async fn carbon_f06_midstream_error_suppresses_fake_success_frames_and_bills_emitted_output() {
    let upstream_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            // Emits partial content (~80 chars) then closes abruptly with NO finish_reason and NO usage
            let partial = "data: {\"id\":\"chatcmpl-cut\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"This is a long partial output emitted before upstream abruptly disconnects midstream.\"},\"finish_reason\":null}]}\n\n";
            ([(header::CONTENT_TYPE, "text/event-stream")], partial).into_response()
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
                id: "cut_prov".into(),
                name: "cut_prov".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                models: vec!["m".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "cut_prov".into(),
            model: "m".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();
    let ck = store
        .create_client_key(KeyProfile {
            name: "f06-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let http = reqwest::Client::new();

    // 1. OpenAI Chat SSE: must emit error and NOT emit `data: [DONE]`
    let openai_body = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&ck)
        .json(&json!({
            "model": "cut_prov/m",
            "stream": true,
            "messages": [{"role": "user", "content": "hello world"}]
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        openai_body.contains("error"),
        "OpenAI stream must contain error: {openai_body}"
    );
    assert!(
        !openai_body.contains("data: [DONE]"),
        "OpenAI stream must NOT emit fake `data: [DONE]` after midstream error: {openai_body}"
    );

    // 2. OpenAI Responses SSE: must emit error and NOT emit `response.completed`
    let resp_body = http
        .post(format!("{gw_url}/v1/responses"))
        .bearer_auth(&ck)
        .json(&json!({
            "model": "cut_prov/m",
            "stream": true,
            "input": "hello world"
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        resp_body.contains("error"),
        "Responses stream must contain error: {resp_body}"
    );
    assert!(
        !resp_body.contains("response.completed"),
        "Responses stream must NOT emit fake `response.completed` after midstream error: {resp_body}"
    );

    // 3. Anthropic Messages SSE: must emit error and NOT emit `message_stop` / `end_turn`
    let anth_body = http
        .post(format!("{gw_url}/v1/messages"))
        .header("x-api-key", &ck)
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "cut_prov/m",
            "max_tokens": 64,
            "stream": true,
            "messages": [{"role": "user", "content": "hello world"}]
        }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        anth_body.contains("error"),
        "Anthropic stream must contain error: {anth_body}"
    );
    assert!(
        !anth_body.contains("message_stop") && !anth_body.contains("end_turn"),
        "Anthropic stream must NOT emit fake `message_stop`/`end_turn` after midstream error: {anth_body}"
    );

    // 4. Budget & usage_log must record fallback tokens + cost from emitted_output_chars
    tokio::time::sleep(Duration::from_millis(80)).await;
    let statuses = state.budget.client_budget_statuses(&store.snapshot());
    let ks = statuses
        .iter()
        .find(|s| s.key_name == "f06-client")
        .unwrap();
    assert!(
        ks.daily_tokens_used >= 45,
        "midstream truncated streams with emitted text must bill fallback tokens, got {}",
        ks.daily_tokens_used
    );
    assert!(
        ks.daily_spent_usd > 0.0,
        "midstream truncated streams with emitted text must bill fallback USD cost"
    );
}

#[tokio::test]
async fn carbon_f07_upstream_body_timeout_size_cap_and_peek_event_cap() {
    use futures_util::stream;

    let upstream_url = serve(
        Router::new()
            .route(
                "/v1/embeddings",
                post(|| async {
                    // Sends 200 OK headers immediately, then stalls body forever (never finishes)
                    let hanging_stream = stream::pending::<Result<Bytes, std::io::Error>>();
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from_stream(hanging_stream))
                        .unwrap()
                }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    // Sends 120 SSE keepalive comments (non-content events) before content
                    let mut body = String::new();
                    for i in 0..120 {
                        body.push_str(&format!(": keepalive-{i}\n\n"));
                    }
                    body.push_str(
                        "data: {\"id\":\"c_ok\",\"object\":\"chat.completion.chunk\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"late\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                    );
                    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
                }),
            ),
    )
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
                id: "hang_prov".into(),
                name: "hang_prov".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                timeouts: rrouter_core::TimeoutPolicy {
                    first_chunk_timeout_secs: 1,
                    idle_chunk_timeout_secs: 1,
                    keepalive_interval_secs: 5,
                    ..rrouter_core::TimeoutPolicy::default()
                },
                models: vec!["m".into(), "emb".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    let ck = store
        .create_client_key(KeyProfile {
            name: "f07-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let http = reqwest::Client::new();

    // 1. Stalled /v1/embeddings body must timeout within ~2.5s (not hang forever!)
    let emb_res = tokio::time::timeout(
        Duration::from_secs(3),
        http.post(format!("{gw_url}/v1/embeddings"))
            .bearer_auth(&ck)
            .json(&json!({"model": "hang_prov/emb", "input": "hello"}))
            .send(),
    )
    .await
    .expect("stalled upstream JSON body must hit timeout instead of hanging")
    .unwrap();
    assert_eq!(emb_res.status().as_u16(), 504);

    // 2. Stream sending 120 empty non-content events before content must fail peek event cap
    let stream_res = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&ck)
        .json(&json!({
            "model": "hang_prov/m",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert!(
        stream_res.status().as_u16() >= 500,
        "stream sending >64 non-content peek events must be rejected before committing, got {}",
        stream_res.status()
    );
}

#[tokio::test]
async fn carbon_f08_hedged_stream_no_double_exec_loser_key_cost_sticky_and_on_provider_end() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SpyProviderEndPlugin(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl rrouter_core::Plugin for SpyProviderEndPlugin {
        fn name(&self) -> &'static str {
            "spy_provider_end"
        }
        async fn on_provider_end(
            &self,
            _px: &rrouter_core::ProviderContext,
            _result: &Result<(), rrouter_core::Fault>,
        ) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    let t0_400_hits = Arc::new(AtomicUsize::new(0));
    let t0_503_hits = Arc::new(AtomicUsize::new(0));
    let t1_hits = Arc::new(AtomicUsize::new(0));
    let h400 = t0_400_hits.clone();
    let h503 = t0_503_hits.clone();
    let h1 = t1_hits.clone();

    let upstream_url = serve(Router::new().route(
        "/v1/chat/completions",
        post(move |Json(body): Json<Value>| {
            let h400 = h400.clone();
            let h503 = h503.clone();
            let h1 = h1.clone();
            async move {
                let model = body["model"].as_str().unwrap_or("");
                let stream = body["stream"].as_bool().unwrap_or(false);
                match model {
                    "m-400" => {
                        h400.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {"message": "bad request"}})),
                        )
                            .into_response()
                    }
                    "m-503" => {
                        h503.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"error": {"message": "unavailable"}})),
                        )
                            .into_response()
                    }
                    "m-slow" => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        Json(json!({
                            "id": "chatcmpl-slow",
                            "object": "chat.completion",
                            "model": "m-slow",
                            "choices": [{"index": 0, "message": {"role": "assistant", "content": "slow"}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                        }))
                        .into_response()
                    }
                    _ => {
                        h1.fetch_add(1, Ordering::SeqCst);
                        if stream {
                            let sse = "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"model\":\"m-ok\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                            ([(header::CONTENT_TYPE, "text/event-stream")], sse).into_response()
                        } else {
                            Json(json!({
                                "id": "chatcmpl-fast",
                                "object": "chat.completion",
                                "model": "m-ok",
                                "choices": [{"index": 0, "message": {"role": "assistant", "content": "fast"}, "finish_reason": "stop"}],
                                "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
                            }))
                            .into_response()
                        }
                    }
                }
            }
        }),
    ))
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f08-master")).unwrap();
    for pid in ["p_slow", "p_fast"] {
        store
            .upsert_provider(
                ProviderConfig {
                    id: pid.into(),
                    name: pid.into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: upstream_url.clone(),
                    models: vec![
                        "m-400".into(),
                        "m-503".into(),
                        "m-slow".into(),
                        "m-ok".into(),
                    ],
                    ..ProviderConfig::default()
                },
                None,
            )
            .unwrap();
    }
    store
        .import_bulk_provider_keys(
            "p_slow",
            "k_slow, sk-slow-key-1111\n",
            rrouter_store::BulkKeyImportOptions::default(),
        )
        .unwrap();
    store
        .import_bulk_provider_keys(
            "p_fast",
            "k_fast, sk-fast-key-2222\n",
            rrouter_store::BulkKeyImportOptions::default(),
        )
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "p_slow".into(),
            model: "m-slow".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();

    // Route 1: hedged stream where primary returns 400 (non-fallbackable)
    store
        .upsert_route(RouteConfig {
            name: "hedge-400".into(),
            hedge_delay_ms: Some(50),
            retry_count: 0,
            targets: vec![
                RouteTarget {
                    provider_id: "p_slow".into(),
                    model: "m-400".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_fast".into(),
                    model: "m-ok".into(),
                    ..RouteTarget::default()
                },
            ],
            ..RouteConfig::default()
        })
        .unwrap();

    // Route 2: hedged stream where primary fails early with 503 -> fallback to secondary WITHOUT retrying primary
    store
        .upsert_route(RouteConfig {
            name: "hedge-503".into(),
            hedge_delay_ms: Some(50),
            retry_count: 0,
            targets: vec![
                RouteTarget {
                    provider_id: "p_slow".into(),
                    model: "m-503".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_fast".into(),
                    model: "m-ok".into(),
                    ..RouteTarget::default()
                },
            ],
            ..RouteConfig::default()
        })
        .unwrap();

    // Route 3: hedged non-stream with sticky_session enabled
    store
        .upsert_route(RouteConfig {
            name: "hedge-sticky".into(),
            hedge_delay_ms: Some(25),
            sticky_session: true,
            retry_count: 0,
            targets: vec![
                RouteTarget {
                    provider_id: "p_slow".into(),
                    model: "m-slow".into(),
                    ..RouteTarget::default()
                },
                RouteTarget {
                    provider_id: "p_fast".into(),
                    model: "m-ok".into(),
                    ..RouteTarget::default()
                },
            ],
            ..RouteConfig::default()
        })
        .unwrap();

    let ck = store
        .create_client_key(KeyProfile {
            name: "f08-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let provider_end_hits = Arc::new(AtomicUsize::new(0));
    let spy: Arc<dyn rrouter_core::Plugin> =
        Arc::new(SpyProviderEndPlugin(provider_end_hits.clone()));
    let state = AppState::new(boot, store.clone(), vec![spy]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let http = reqwest::Client::new();

    // 1. 400 Bad Request on hedged stream must NOT fallback or re-execute t0
    let r400 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&ck)
        .json(&json!({
            "model": "hedge-400",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r400.status().as_u16(), 400);
    assert_eq!(
        t0_400_hits.load(Ordering::SeqCst),
        1,
        "hedged stream primary 400 must be called exactly once (no double-exec)"
    );
    assert_eq!(
        t1_hits.load(Ordering::SeqCst),
        0,
        "400 Bad Request must not fall back to secondary"
    );

    // 2. 503 early failure on hedged stream must NOT re-execute t0 before trying t1
    let r503 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&ck)
        .json(&json!({
            "model": "hedge-503",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r503.status().as_u16(), 200);
    let _ = r503.text().await.unwrap();
    assert_eq!(
        t0_503_hits.load(Ordering::SeqCst),
        1,
        "hedged stream primary 503 must be called exactly once (no fallthrough re-exec of t0)"
    );

    // 3. Hedged non-stream with sticky_session: t1 wins, t0's provider key k_slow is billed, sticky header emitted
    let r_sticky = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&ck)
        .header("x-session-id", "sess-hedge-1")
        .json(&json!({
            "model": "hedge-sticky",
            "messages": [{"role": "user", "content": "hello world prompt text with enough tokens to bill loser"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_sticky.status().as_u16(), 200);
    assert!(
        r_sticky.headers().get("x-rrouter-sticky-target").is_some(),
        "execute_hedged_chat must record sticky binding and emit x-rrouter-sticky-target"
    );

    tokio::time::sleep(Duration::from_millis(50)).await;
    let k_slow_id = store.list_provider_keys("p_slow")[0].id.clone();
    assert!(
        state.budget.provider_key_spend(&k_slow_id) > 0.0,
        "hedge loser provider key `{k_slow_id}` must be charged for hedge-lost input cost, got {}",
        state.budget.provider_key_spend(&k_slow_id)
    );
    assert!(
        provider_end_hits.load(Ordering::SeqCst) >= 3,
        "on_provider_end must be called on hedged chat and stream paths, got {}",
        provider_end_hits.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn carbon_f12_session_cookie_secure_multi_hop_case_insensitive_and_logout_clear() {
    let boot = BootConfig {
        db_path: ":memory:".into(),
        trusted_proxies: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
    let state = AppState::new(boot, store, vec![]).unwrap();
    let gw_url = serve(build_router(state)).await;
    let http = reqwest::Client::new();

    // Multi-hop uppercase X-Forwarded-Proto: "HTTPS, http" must emit `; Secure` on login & logout
    let login = http
        .post(format!("{gw_url}/admin/api/login"))
        .header("x-forwarded-proto", "HTTPS, http")
        .json(&json!({"username": "admin", "password": "rrouter-admin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status().as_u16(), 200);
    let set_cookie = login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        set_cookie.contains("; Secure"),
        "login Set-Cookie must contain `; Secure` for `X-Forwarded-Proto: HTTPS, http`, got: {set_cookie}"
    );

    let cookie_pair = set_cookie.split(';').next().unwrap();
    let logout = http
        .post(format!("{gw_url}/admin/api/logout"))
        .header("x-forwarded-proto", "HTTPS, http")
        .header(header::COOKIE, cookie_pair)
        .send()
        .await
        .unwrap();
    assert_eq!(logout.status().as_u16(), 200);
    let clear_cookie = logout
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        clear_cookie.contains("; Secure"),
        "logout clear Set-Cookie must include `; Secure` on HTTPS, got: {clear_cookie}"
    );
}

#[tokio::test]
async fn carbon_f13_video_isolation_vision_keypool_detail_and_exact_cache_no_double_charge() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let chat_hits = Arc::new(AtomicUsize::new(0));
    let chat_hits_c = chat_hits.clone();
    let vision_hits = Arc::new(AtomicUsize::new(0));
    let vision_hits_c = vision_hits.clone();

    let upstream_url = serve(
        Router::new()
            .route(
                "/v1/videos",
                post(|| async {
                    Json(json!({"id": "up_vid_1", "status": "queued"}))
                }),
            )
            .route(
                "/v1/videos/up_vid_1",
                axum::routing::get(|| async {
                    Json(json!({"id": "up_vid_1", "status": "completed"}))
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                    let ch = chat_hits_c.clone();
                    let vh = vision_hits_c.clone();
                    async move {
                        let model = body["model"].as_str().unwrap_or("");
                        let auth = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("");
                        if model == "vis-model" {
                            if auth.contains("vis-429") {
                                return (
                                    StatusCode::TOO_MANY_REQUESTS,
                                    Json(json!({"error": {"message": "rate limited"}})),
                                )
                                    .into_response();
                            }
                            vh.fetch_add(1, Ordering::SeqCst);
                            let detail = serde_json::to_string(&body).unwrap_or_default();
                            return Json(json!({
                                "id": "vis-1",
                                "object": "chat.completion",
                                "model": "vis-model",
                                "choices": [{"index": 0, "message": {"role": "assistant", "content": format!("desc:{detail}")}, "finish_reason": "stop"}],
                                "usage": {"prompt_tokens": 20, "completion_tokens": 10, "total_tokens": 30}
                            }))
                            .into_response();
                        }
                        ch.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "id": "chat-1",
                            "object": "chat.completion",
                            "model": model,
                            "choices": [{"index": 0, "message": {"role": "assistant", "content": "cached answer"}, "finish_reason": "stop"}],
                            "usage": {"prompt_tokens": 40, "completion_tokens": 10, "total_tokens": 50}
                        }))
                        .into_response()
                    }
                }),
            ),
    )
    .await;

    let boot = BootConfig {
        db_path: ":memory:".into(),
        allow_unauthenticated_local: true,
        exact_cache_enabled: true,
        exact_cache_ttl_secs: 300,
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f13-master")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "p_f13".into(),
                name: "p_f13".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: upstream_url,
                rotation: rrouter_core::Rotation::FillFirst,
                models: vec!["sora".into(), "text-only".into(), "vis-model".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .import_bulk_provider_keys(
            "p_f13",
            "k429, sk-vis-429-1111\nkok, sk-vis-ok-2222\n",
            rrouter_store::BulkKeyImportOptions::default(),
        )
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "p_f13".into(),
            model: "vis-model".into(),
            input_per_million: 1000.0,
            output_per_million: 1000.0,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_model_flags(rrouter_core::ModelFlags {
            provider_id: "p_f13".into(),
            model: "text-only".into(),
            supports_vision: false,
            supports_tools: true,
            supports_reasoning: false,
            free_tier_data_policy: false,
        })
        .unwrap();
    store
        .upsert_route(RouteConfig {
            name: "vis-route".into(),
            targets: vec![RouteTarget {
                provider_id: "p_f13".into(),
                model: "text-only".into(),
                ..RouteTarget::default()
            }],
            vision_adapter: rrouter_core::VisionAdapterConfig {
                enabled: true,
                vision_targets: vec![RouteTarget {
                    provider_id: "p_f13".into(),
                    model: "vis-model".into(),
                    ..RouteTarget::default()
                }],
                ..rrouter_core::VisionAdapterConfig::default()
            },
            ..RouteConfig::default()
        })
        .unwrap();

    let key_owner = store
        .create_client_key(KeyProfile {
            name: "f13-owner".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let http = reqwest::Client::new();

    // 1. Video owns_job isolation: unauthenticated local caller must NOT access a key-owned job
    let v_create = http
        .post(format!("{gw_url}/v1/videos"))
        .bearer_auth(&key_owner)
        .json(&json!({"model": "p_f13/sora", "prompt": "cat"}))
        .send()
        .await
        .unwrap();
    assert_eq!(v_create.status().as_u16(), 200);
    let vid = v_create.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let unauth_get = http
        .get(format!("{gw_url}/v1/videos/{vid}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        unauth_get.status().as_u16(),
        404,
        "unauthenticated local caller must NOT read video job owned by a client key"
    );

    // 2. VisionAdapter key pool failover (429 -> kok) + detail cache key separation + provider key spend
    let img_low = json!({
        "model": "vis-route",
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "describe"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA", "detail": "low"}}
            ]
        }]
    });
    let img_high = json!({
        "model": "vis-route",
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "describe"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA", "detail": "high"}}
            ]
        }]
    });
    let r_low = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_owner)
        .json(&img_low)
        .send()
        .await
        .unwrap();
    assert_eq!(r_low.status().as_u16(), 200);
    let r_high = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&key_owner)
        .json(&img_high)
        .send()
        .await
        .unwrap();
    assert_eq!(r_high.status().as_u16(), 200);
    assert_eq!(
        vision_hits.load(Ordering::SeqCst),
        2,
        "different image detail (`low` vs `high`) must not collide in vision cache"
    );
    let kok_id = store
        .list_provider_keys("p_f13")
        .into_iter()
        .find(|k| k.label == "kok")
        .unwrap()
        .id;
    assert!(
        state.budget.provider_key_spend(&kok_id) > 0.0,
        "VisionAdapter must attribute spend to provider_key_id `{kok_id}`"
    );

    // 3. ExactCache HIT must NOT double-charge client token budget
    let cache_key = store
        .create_client_key(KeyProfile {
            name: "f13-cache".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;
    let body_cache = json!({
        "model": "p_f13/text-only",
        "messages": [{"role": "user", "content": "exact cache me"}]
    });
    let c1 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&cache_key)
        .json(&body_cache)
        .send()
        .await
        .unwrap();
    assert_eq!(c1.status().as_u16(), 200);
    tokio::time::sleep(Duration::from_millis(40)).await;
    let tok_after_1 = state
        .budget
        .client_budget_statuses(&store.snapshot())
        .into_iter()
        .find(|s| s.key_name == "f13-cache")
        .unwrap()
        .daily_tokens_used;

    let c2 = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&cache_key)
        .json(&body_cache)
        .send()
        .await
        .unwrap();
    assert_eq!(c2.status().as_u16(), 200);
    assert_eq!(
        c2.headers()
            .get("x-rrouter-cache")
            .and_then(|v| v.to_str().ok()),
        Some("HIT")
    );
    tokio::time::sleep(Duration::from_millis(40)).await;
    let tok_after_2 = state
        .budget
        .client_budget_statuses(&store.snapshot())
        .into_iter()
        .find(|s| s.key_name == "f13-cache")
        .unwrap()
        .daily_tokens_used;
    assert_eq!(
        tok_after_1, tok_after_2,
        "ExactCache HIT must not charge tokens a second time (was {tok_after_1}, became {tok_after_2})"
    );
}

#[tokio::test]
async fn carbon_f17_f18_slash_model_delete_bulk_limit_and_cooldown_status() {
    let boot = BootConfig {
        db_path: ":memory:".into(),
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("f18-master")).unwrap();
    store
        .upsert_provider(
            ProviderConfig {
                id: "openrouter".into(),
                name: "OpenRouter".into(),
                base_url: "https://openrouter.ai/api/v1".into(),
                models: vec!["openai/gpt-4o-mini".into()],
                ..ProviderConfig::default()
            },
            None,
        )
        .unwrap();
    store
        .upsert_price(rrouter_core::ModelPrice {
            provider_id: "openrouter".into(),
            model: "openai/gpt-4o-mini".into(),
            input_per_million: 0.15,
            output_per_million: 0.60,
            ..rrouter_core::ModelPrice::default()
        })
        .unwrap();
    store
        .upsert_model_flags(rrouter_core::ModelFlags {
            provider_id: "openrouter".into(),
            model: "openai/gpt-4o-mini".into(),
            supports_vision: true,
            supports_tools: true,
            supports_reasoning: false,
            free_tier_data_policy: false,
        })
        .unwrap();
    let (sess_tok, sess) = store.create_admin_session("admin", 24).unwrap();

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = serve(build_router(state.clone())).await;
    let http = reqwest::Client::new();
    let cookie = format!("rrouter_session={sess_tok}");

    // 1. F-17: DELETE price & model-flags with unencoded `/` in model name (reverse-proxy safe)
    let del_p = http
        .delete(format!(
            "{gw_url}/admin/api/prices/openrouter/openai/gpt-4o-mini"
        ))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &sess.csrf_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        del_p.status().as_u16(),
        200,
        "DELETE /admin/api/prices/{{provider}}/openai/gpt-4o-mini must succeed"
    );
    assert!(store.list_prices().is_empty());

    let del_f = http
        .delete(format!(
            "{gw_url}/admin/api/model-flags/openrouter/openai/gpt-4o-mini"
        ))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &sess.csrf_token)
        .send()
        .await
        .unwrap();
    assert_eq!(
        del_f.status().as_u16(),
        200,
        "DELETE /admin/api/model-flags/{{provider}}/openai/gpt-4o-mini must succeed"
    );
    assert!(store.list_model_flags().is_empty());

    // 2. F-18: bulk-create with >500 profiles array must be rejected 400
    let too_many: Vec<KeyProfile> = (0..501)
        .map(|i| KeyProfile {
            name: format!("k{i}"),
            ..KeyProfile::default()
        })
        .collect();
    let bulk_res = http
        .post(format!("{gw_url}/admin/api/keys/bulk-create"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &sess.csrf_token)
        .json(&json!({"profiles": too_many}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bulk_res.status().as_u16(),
        400,
        "bulk-create with 501 profiles must be rejected with 400"
    );

    // 3. F-18: ProviderKeyStatus::Cooldown in DB must put key in cooldown on sync
    store
        .import_bulk_provider_keys(
            "openrouter",
            "k_cool, sk-cool-key-1111\n",
            rrouter_store::BulkKeyImportOptions::default(),
        )
        .unwrap();
    let kid = store.list_provider_keys("openrouter")[0].id.clone();
    store
        .set_provider_key_status(
            &kid,
            rrouter_core::ProviderKeyStatus::Cooldown,
            Some("test"),
        )
        .unwrap();
    let snap = store.snapshot();
    let prov = snap.providers.get("openrouter").unwrap();
    let outcome = state.routing.key_pools().pick_key_for_model(
        &snap,
        prov,
        "openai/gpt-4o-mini",
        &std::collections::HashSet::new(),
    );
    assert!(
        matches!(outcome, rrouter_plugins::PickOutcome::Exhausted),
        "DB ProviderKeyStatus::Cooldown must prevent key from being picked, got {outcome:?}"
    );
}
