pub mod admin;
pub mod ai;
pub mod auth;
pub mod media;
pub mod observability;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rrouter_core::{BootConfig, CredentialSource, Fault, GatewayResult, Plugin};
use rrouter_plugins::{
    ApiKeyCredentialSource, BudgetPlugin, BudgetTracker, CredentialsPlugin, ExactCachePlugin,
    PricingPlugin, ProviderKeyPoolManager, RequestLogPlugin, ResponsesStatePlugin, RoutingEngine,
    ToolCompressionPlugin, VisionAdapterPlugin,
};
use rrouter_store::GatewayStore;
use rrouter_upstream::UpstreamClient;
use serde_json::json;
use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tracing::info;

use crate::auth::{enforce_admin_password_policy, enforce_public_bind_policy};

pub struct AppState {
    pub boot: BootConfig,
    pub store: Arc<GatewayStore>,
    pub upstream: UpstreamClient,
    pub credentials: Arc<dyn CredentialSource>,
    pub budget: Arc<BudgetTracker>,
    pub routing: Arc<RoutingEngine>,
    pub exact_cache: Arc<ExactCachePlugin>,
    pub plugins: Arc<Vec<Arc<dyn Plugin>>>,
    pub responses_state: Option<Arc<ResponsesStatePlugin>>,
    pub upload_semaphore: Arc<Semaphore>,
    pub alerts: observability::AlertDispatcher,

    pub login_failures:
        parking_lot::Mutex<std::collections::HashMap<String, (u32, std::time::Instant)>>,
}

impl AppState {
    pub fn new(
        boot: BootConfig,
        store: Arc<GatewayStore>,
        extra_plugins: Vec<Arc<dyn Plugin>>,
    ) -> GatewayResult<Arc<Self>> {
        let upstream = UpstreamClient::with_allowed_hosts(boot.allowed_base_url_hosts.clone())?;
        let outbound_http =
            UpstreamClient::build_ssrf_safe_client(boot.allowed_webhook_hosts.clone())?;
        let alerts = observability::AlertDispatcher::new(store.clone(), outbound_http.clone());
        let budget = BudgetTracker::new(&store);
        let key_pools = Arc::new(ProviderKeyPoolManager::with_budget(budget.clone()));
        {
            let hook_store = store.clone();
            let hook_alerts = alerts.clone();
            key_pools.set_key_disabled_hook(Arc::new(move |provider_id, key_id, reason| {
                if hook_store.cached_alert_config().on_key_disabled {
                    hook_alerts.emit_keyed(
                        format!("provider_key_disabled:{provider_id}/{key_id}"),
                        "provider_key_disabled",
                        "critical",
                        format!("Provider `{provider_id}` key `{key_id}` auto-disabled: {reason}"),
                    );
                }
            }));
        }
        let credentials: Arc<dyn CredentialSource> = Arc::new(
            ApiKeyCredentialSource::with_key_pools(store.clone(), key_pools.clone()),
        );
        let routing = Arc::new(
            RoutingEngine::with_key_pools_and_budget(
                store.clone(),
                upstream.clone(),
                boot.max_global_concurrency,
                key_pools.clone(),
                Some(budget.clone()),
            )
            .with_default_anthropic_max_tokens(boot.default_anthropic_max_tokens),
        );

        let responses_state = Arc::new(ResponsesStatePlugin::new(
            store.clone(),
            boot.responses_state_enabled,
            boot.responses_state_ttl_hours,
        ));
        let tool_compression = Arc::new(ToolCompressionPlugin::new(
            store.clone(),
            boot.tool_compression_enabled,
            boot.tool_compression_max_chars,
        ));
        let exact_cache = Arc::new(ExactCachePlugin::new(
            store.clone(),
            boot.exact_cache_enabled,
            boot.exact_cache_ttl_secs,
            boot.exact_cache_max_entries,
        ));

        let observability_plugin = Arc::new(observability::ObservabilityPlugin::new(
            store.clone(),
            alerts.clone(),
            outbound_http,
            boot.otlp_endpoint.as_deref(),
        ));

        let mut plugins: Vec<Arc<dyn Plugin>> = vec![
            observability_plugin,
            responses_state.clone(),
            Arc::new(BudgetPlugin::with_store(budget.clone(), store.clone())),
            tool_compression,
            exact_cache.clone(),
            Arc::new(CredentialsPlugin::new(credentials.clone())),
            Arc::new(VisionAdapterPlugin::with_budget_and_pools(
                store.clone(),
                upstream.clone(),
                credentials.clone(),
                budget.clone(),
                key_pools,
            )),
        ];
        plugins.extend(extra_plugins);
        plugins.push(Arc::new(PricingPlugin::new(store.clone())));
        plugins.push(Arc::new(RequestLogPlugin::new(store.clone())));

        let upload_semaphore = Arc::new(Semaphore::new(boot.max_upload_concurrency.max(1)));

        Ok(Arc::new(Self {
            boot,
            store,
            upstream,
            credentials,
            budget,
            routing,
            exact_cache,
            plugins: Arc::new(plugins),
            responses_state: Some(responses_state),
            upload_semaphore,
            alerts,
            login_failures: parking_lot::Mutex::new(std::collections::HashMap::new()),
        }))
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let body_limit = DefaultBodyLimit::max(state.boot.max_json_body_bytes);
    Router::new()
        .route("/healthz", get(healthz_handler))
        .route("/metrics", get(observability::metrics_handler))
        .route("/v1/chat/completions", post(ai::openai_chat_handler))
        .route("/v1/messages", post(ai::anthropic_messages_handler))
        .route("/v1/responses", post(ai::openai_responses_handler))
        .route(
            "/v1beta/models/{*model_action}",
            post(ai::gemini_generate_handler),
        )
        .route("/v1/models", get(ai::list_models_openai))
        .route("/v1beta/models", get(ai::list_models_gemini))
        .route("/v1/embeddings", post(media::embeddings_handler))
        .route(
            "/v1/images/generations",
            post(media::images_generations_handler),
        )
        .route("/v1/audio/speech", post(media::audio_speech_handler))
        .route(
            "/v1/audio/transcriptions",
            post(media::audio_transcriptions_handler),
        )
        .route("/v1/videos", post(media::video_create_handler))
        .route("/v1/videos/{id}", get(media::video_status_handler))
        .route("/v1/videos/{id}/content", get(media::video_content_handler))
        .route("/admin/api/login", post(admin::login_handler))
        .route("/admin/api/logout", post(admin::logout_handler))
        .route("/admin/api/me", get(admin::me_handler))
        .route("/admin/api/summary", get(admin::summary_handler))
        .route("/admin/api/timeseries", get(admin::timeseries_handler))
        .route("/admin/api/tasks", get(admin::tasks_handler))
        .route("/admin/api/logs", get(admin::logs_handler))
        .route(
            "/admin/api/logs/export.csv",
            get(admin::export_logs_csv_handler),
        )
        .route("/admin/api/logs/stream", get(admin::logs_stream_handler))
        .route("/admin/api/audit-logs", get(admin::audit_logs_handler))
        .route(
            "/admin/api/providers",
            get(admin::list_providers_handler).post(admin::upsert_provider_handler),
        )
        .route(
            "/admin/api/providers/status",
            get(admin::providers_status_handler),
        )
        .route(
            "/admin/api/providers/health-check",
            post(admin::probe_all_providers_health_handler),
        )
        .route(
            "/admin/api/providers/{id}",
            delete(admin::delete_provider_handler),
        )
        .route(
            "/admin/api/providers/{id}/health-check",
            post(admin::probe_provider_health_handler),
        )
        .route(
            "/admin/api/providers/{id}/fetch-models",
            post(admin::fetch_provider_models_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys",
            get(admin::list_provider_keys_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys/preview",
            post(admin::preview_provider_keys_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys/import",
            post(admin::import_provider_keys_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys/bulk",
            post(admin::bulk_provider_keys_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys/test",
            post(admin::test_all_provider_keys_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys/{key_id}",
            put(admin::update_provider_key_handler).delete(admin::delete_provider_key_handler),
        )
        .route(
            "/admin/api/providers/{id}/keys/{key_id}/test",
            post(admin::test_single_provider_key_handler),
        )
        .route(
            "/admin/api/routes",
            get(admin::list_routes_handler).post(admin::upsert_route_handler),
        )
        .route(
            "/admin/api/routes/simulate",
            post(admin::simulate_route_handler),
        )
        .route("/admin/api/cache/clear", post(admin::clear_cache_handler))
        .route(
            "/admin/api/routes/{name}",
            delete(admin::delete_route_handler),
        )
        .route(
            "/admin/api/keys",
            get(admin::list_keys_handler).post(admin::create_key_handler),
        )
        .route(
            "/admin/api/keys/budgets",
            get(admin::list_key_budgets_handler),
        )
        .route(
            "/admin/api/keys/bulk-create",
            post(admin::bulk_create_keys_handler),
        )
        .route(
            "/admin/api/keys/bulk-revoke",
            post(admin::bulk_revoke_keys_handler),
        )
        .route(
            "/admin/api/keys/{id}/profile",
            put(admin::update_key_profile_handler),
        )
        .route(
            "/admin/api/keys/{id}/revoke",
            post(admin::revoke_key_handler),
        )
        .route(
            "/admin/api/prices",
            get(admin::list_prices_handler)
                .post(admin::upsert_price_handler)
                .delete(admin::delete_price_query_handler),
        )
        .route(
            "/admin/api/prices/{provider_id}/{*model}",
            delete(admin::delete_price_handler),
        )
        .route(
            "/admin/api/model-flags",
            get(admin::list_flags_handler)
                .post(admin::upsert_flags_handler)
                .delete(admin::delete_flags_query_handler),
        )
        .route(
            "/admin/api/model-flags/{provider_id}/{*model}",
            delete(admin::delete_flags_handler),
        )
        .route("/admin/api/config/export", get(admin::export_toml_handler))
        .route("/admin/api/config/import", post(admin::import_toml_handler))
        .route(
            "/admin/api/settings/alerts",
            get(admin::get_alerts_handler).put(admin::put_alerts_handler),
        )
        .route(
            "/admin/api/settings/alerts/test",
            post(admin::test_alerts_handler),
        )
        .route("/admin/api/db/backup", get(admin::backup_db_handler))
        .route(
            "/admin/api/db/restore",
            post(admin::restore_db_handler).layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route("/", get(admin::root_redirect))
        .route("/ui", get(admin::root_redirect))
        .route("/ui/", get(admin::ui_static_handler))
        .route("/ui/{*path}", get(admin::ui_static_handler))
        .layer(body_limit)
        .with_state(state)
}

async fn healthz_handler(
    State(state): State<Arc<AppState>>,
) -> (StatusCode, Json<serde_json::Value>) {
    let snap = state.store.snapshot();
    (
        StatusCode::OK,
        Json(json!({
            "status": "ok",
            "service": "rrouter",
            "version": env!("CARGO_PKG_VERSION"),
            "snapshot_version": snap.version,
            "active_keys": snap.active_key_count,
            "dropped_logs": state.store.dropped_log_count(),
        })),
    )
}

pub async fn serve(state: Arc<AppState>) -> GatewayResult<()> {
    enforce_public_bind_policy(&state.boot, &state.store)?;
    enforce_admin_password_policy(&state.boot)?;
    let listener = tokio::net::TcpListener::bind(&state.boot.bind)
        .await
        .map_err(|e| {
            Fault::internal(format!("failed to bind {}", state.boot.bind))
                .with_internal(e.to_string())
        })?;
    info!(bind = %state.boot.bind, "rrouter listening");

    let store = state.store.clone();
    tokio::spawn(async move {
        let mut last_seen = None;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tick.tick().await;
            if let Err(e) = store.reload_if_changed_async(&mut last_seen).await {
                tracing::warn!("config reload failed: {e}");
            }
        }
    });

    if state.boot.health_check_interval_secs > 0 {
        let hc_routing = state.routing.clone();
        let hc_creds = state.credentials.clone();
        let every = Duration::from_secs(state.boot.health_check_interval_secs.max(10));
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(every);
            loop {
                tick.tick().await;
                let _ = hc_routing
                    .probe_all_enabled_providers(hc_creds.as_ref())
                    .await;
            }
        });
    }

    let drain = Duration::from_secs(state.boot.shutdown_timeout_secs);
    let (signalled_tx, signalled_rx) = tokio::sync::oneshot::channel::<()>();
    let store_shutdown = state.store.clone();
    let server = axum::serve(
        listener,
        build_router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        let _ = signalled_tx.send(());
    })
    .into_future();
    let result = tokio::select! {
        r = server => r.map_err(|e| Fault::internal("server error").with_internal(e.to_string())),
        _ = async {
            let _ = signalled_rx.await;
            tokio::time::sleep(drain).await;
        } => {
            tracing::warn!("shutdown timeout reached, closing remaining connections");
            Ok(())
        }
    };

    tokio::time::sleep(Duration::from_millis(400)).await;
    store_shutdown.shutdown();
    result
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    info!("shutdown signal received, draining active requests...");
}
