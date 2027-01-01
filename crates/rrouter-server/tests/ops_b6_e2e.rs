#![allow(clippy::unwrap_used)]

use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use parking_lot::Mutex;
use rrouter_core::{
    ApiFormat, BootConfig, KeyProfile, ProviderConfig, RouteConfig, RouteTarget, VendorPreset,
};
use rrouter_server::{build_router, AppState};
use rrouter_store::{GatewayStore, SecretCipher};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

#[derive(Default)]
struct CollectorMocks {
    otlp_payloads: Mutex<Vec<Value>>,
    webhook_payloads: Mutex<Vec<Value>>,
}

async fn mock_chat() -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "id": "cmpl-b6",
            "object": "chat.completion",
            "model": "gpt-ops",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": "operational-ok" },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20 }
        })),
    )
        .into_response()
}

async fn mock_otlp_traces(
    State(st): State<Arc<CollectorMocks>>,
    Json(payload): Json<Value>,
) -> Response {
    st.otlp_payloads.lock().push(payload);
    (StatusCode::OK, Json(json!({}))).into_response()
}

async fn mock_webhook(
    State(st): State<Arc<CollectorMocks>>,
    Json(payload): Json<Value>,
) -> Response {
    st.webhook_payloads.lock().push(payload);
    (StatusCode::OK, Json(json!({"received": true}))).into_response()
}

async fn spawn_server(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn ops_b6_per_ip_login_metrics_otel_webhook_audit_csv_and_backup_restore() {
    let collectors = Arc::new(CollectorMocks::default());
    let collector_url = spawn_server(
        Router::new()
            .route("/v1/chat/completions", post(mock_chat))
            .route("/v1/traces", post(mock_otlp_traces))
            .route("/webhook", post(mock_webhook))
            .with_state(collectors.clone())
            .layer(DefaultBodyLimit::disable()),
    )
    .await;

    let boot = BootConfig {
        bind: "127.0.0.1:0".into(),
        db_path: ":memory:".into(),
        metrics_bearer_token: Some("prom-secret-token".into()),
        otlp_endpoint: Some(collector_url.clone()),
        trusted_proxies: vec!["127.0.0.1".into()],
        allowed_base_url_hosts: vec!["127.0.0.1".into()],
        allowed_webhook_hosts: vec!["127.0.0.1".into()],
        ..BootConfig::default()
    };
    let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("ops-b6-key")).unwrap();

    store
        .upsert_provider(
            ProviderConfig {
                id: "ops_prov".into(),
                name: "Ops Provider".into(),
                preset: VendorPreset::CustomOpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: collector_url.clone(),
                models: vec!["gpt-ops".into()],
                ..ProviderConfig::default()
            },
            Some("sk-ops-provider-secret-7777"),
        )
        .unwrap();

    store
        .upsert_route(RouteConfig {
            name: "ops-route".into(),
            targets: vec![RouteTarget {
                provider_id: "ops_prov".into(),
                model: "gpt-ops".into(),
                ..RouteTarget::default()
            }],
            ..RouteConfig::default()
        })
        .unwrap();

    let client_key = store
        .create_client_key(KeyProfile {
            name: "ops-client".into(),
            ..KeyProfile::default()
        })
        .unwrap()
        .raw_key;

    let state = AppState::new(boot, store.clone(), vec![]).unwrap();
    let gw_url = spawn_server(build_router(state)).await;
    let http = reqwest::Client::new();

    let mut attacker_last = 0;
    for _ in 0..11 {
        let r = http
            .post(format!("{gw_url}/admin/api/login"))
            .header("x-forwarded-for", "198.51.100.99")
            .json(&json!({"username": "admin", "password": "wrong-password"}))
            .send()
            .await
            .unwrap();
        attacker_last = r.status().as_u16();
    }
    assert_eq!(attacker_last, 429);

    let legit_login = http
        .post(format!("{gw_url}/admin/api/login"))
        .header("x-forwarded-for", "203.0.113.10")
        .json(&json!({"username": "admin", "password": "rrouter-admin"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        legit_login.status(),
        200,
        "legitimate IP must not be locked out by another IP's failed logins"
    );
    let cookie = legit_login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let csrf = legit_login.json::<Value>().await.unwrap()["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();

    let put_alert = http
        .put(format!("{gw_url}/admin/api/settings/alerts"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({
            "webhook_url": format!("{collector_url}/webhook"),
            "on_key_disabled": true,
            "on_budget_warning": true,
            "on_provider_unhealthy": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(put_alert.status(), 200);

    let test_alert = http
        .post(format!("{gw_url}/admin/api/settings/alerts/test"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(test_alert.status(), 200);
    assert_eq!(collectors.webhook_payloads.lock().len(), 1);

    let trace_id = "4bf92f3577b34da6a3ce929d0e0e4736";
    let chat_res = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .header("traceparent", format!("00-{trace_id}-00f067aa0ba902b7-01"))
        .json(&json!({
            "model": "ops-route",
            "messages": [{"role": "user", "content": "hello otel"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat_res.status(), 200);
    assert_eq!(
        chat_res
            .headers()
            .get("x-trace-id")
            .unwrap()
            .to_str()
            .unwrap(),
        trace_id
    );

    tokio::time::sleep(Duration::from_millis(380)).await;

    {
        let otlp = collectors.otlp_payloads.lock();
        assert!(!otlp.is_empty(), "expected OTLP trace batch");
        let dumped = serde_json::to_string(&*otlp).unwrap();
        assert!(dumped.contains(trace_id), "{dumped}");
        assert!(dumped.contains("gpt-ops"), "{dumped}");
    }

    let unauth_metrics = http.get(format!("{gw_url}/metrics")).send().await.unwrap();
    assert_eq!(unauth_metrics.status(), 401);

    let prom_resp = http
        .get(format!("{gw_url}/metrics"))
        .bearer_auth("prom-secret-token")
        .send()
        .await
        .unwrap();
    assert_eq!(prom_resp.status(), 200);
    let prom_text = prom_resp.text().await.unwrap();
    assert!(prom_text.contains("rrouter_requests_total{outcome=\"ok\"} 1"));
    assert!(prom_text.contains("rrouter_provider_healthy{provider=\"ops_prov\"} 1"));

    let csv_resp = http
        .get(format!("{gw_url}/admin/api/logs/export.csv"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(csv_resp.status(), 200);
    let csv_text = csv_resp.text().await.unwrap();
    assert!(csv_text.starts_with("id,timestamp,key_name,"));
    assert!(csv_text.contains("ops-client"));
    assert!(csv_text.contains("ops-route"));

    let audits: Vec<Value> = http
        .get(format!("{gw_url}/admin/api/audit-logs"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(audits.iter().any(|a| a["action"] == "admin.login"));
    assert!(audits.iter().any(|a| a["action"] == "admin.login_failed"));
    assert!(audits.iter().any(|a| a["action"] == "alerts.update"));

    let backup_resp = http
        .get(format!("{gw_url}/admin/api/db/backup"))
        .header(header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(backup_resp.status(), 200);
    let backup_bytes = backup_resp.bytes().await.unwrap();
    assert!(backup_bytes.starts_with(b"SQLite format 3\0"));

    let del_route = http
        .delete(format!("{gw_url}/admin/api/routes/ops-route"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(del_route.status(), 200);

    let broken_chat = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({"model": "ops-route", "messages": [{"role": "user", "content": "gone"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(broken_chat.status(), 404);

    let restore_resp = http
        .post(format!("{gw_url}/admin/api/db/restore"))
        .header(header::COOKIE, &cookie)
        .header("x-csrf-token", &csrf)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(backup_bytes)
        .send()
        .await
        .unwrap();
    assert_eq!(restore_resp.status(), 200);

    let restored_chat = http
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(&client_key)
        .json(&json!({"model": "ops-route", "messages": [{"role": "user", "content": "back!"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(restored_chat.status(), 200);
}
