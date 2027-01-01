mod analytics;
mod config_crud;
mod keys_sessions;
mod state;

use arc_swap::ArcSwap;
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use rrouter_core::{
    BootConfig, ClientKeyRecord, ConfigSnapshot, Fault, GatewayResult, KeyProfile, ModelFlags,
    ModelPrice, ProviderConfig, RequestLogEntry, RequestOutcome, RouteConfig,
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc};
use tracing::error;

use crate::crypto::SecretCipher;
use crate::migrations::run_migrations;
use crate::ops::{decode_alert_config_raw, read_alert_config_raw, AlertConfig};
use crate::provider_keys::{load_all_provider_keys, migrate_legacy_provider_secrets};
use crate::worker::{SqliteReadPool, SqliteWorker};

use analytics::{insert_log_batch, prune_expired_records};

const SQLITE_READ_POOL_SIZE: usize = 4;
pub(crate) const ANALYTICS_CACHE_TTL: Duration = Duration::from_secs(5);
pub(crate) const ANALYTICS_CACHE_MAX_ENTRIES: usize = 64;

#[derive(Debug, Clone, Serialize)]
pub struct CreatedClientKey {
    pub record: ClientKeyRecord,

    pub raw_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminSession {
    pub username: String,
    pub csrf_token: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct LogQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub key_name: Option<String>,
    pub route: Option<String>,
    pub provider_id: Option<String>,
    pub outcome: Option<String>,
    pub since_hours: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct InitialSpendSnapshot {
    pub client_daily_usd: HashMap<String, f64>,
    pub client_monthly_usd: HashMap<String, f64>,
    pub client_daily_tokens: HashMap<String, u64>,
    pub client_monthly_tokens: HashMap<String, u64>,
    pub provider_key_usd: HashMap<String, f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageSummary {
    pub total_requests: u64,
    pub ok_requests: u64,
    pub fallback_requests: u64,
    pub error_requests: u64,
    pub hedge_lost_requests: u64,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_cached_tokens: u64,
    pub total_reasoning_tokens: u64,
    pub total_cost_usd: f64,
    pub hedge_estimated_cost_usd: f64,
    pub avg_latency_ms: f64,
    pub vision_adapter_requests: u64,
    pub dropped_logs: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimeSeriesBucket {
    pub bucket: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskGroupSummary {
    pub task_id: String,
    pub key_name: String,

    pub is_estimated: bool,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub request_count: u64,
    pub fallback_count: u64,
    pub error_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub total_cost_usd: f64,
    pub routes: Vec<String>,
    pub models: Vec<String>,
}

#[derive(Debug, Default)]
struct RuntimeMetrics {
    ok_requests: AtomicU64,
    fallback_requests: AtomicU64,
    error_requests: AtomicU64,
    hedge_lost_requests: AtomicU64,
    input_tokens: AtomicU64,
    output_tokens: AtomicU64,
    cached_tokens: AtomicU64,
    cache_write_tokens: AtomicU64,
    reasoning_tokens: AtomicU64,
    estimated_cost_nano_usd: AtomicU64,
    hedge_estimated_cost_nano_usd: AtomicU64,
}

#[derive(Debug, Clone, Default)]
pub struct RuntimeMetricsSnapshot {
    pub ok_requests: u64,
    pub fallback_requests: u64,
    pub error_requests: u64,
    pub hedge_lost_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub estimated_cost_usd: f64,
    pub hedge_estimated_cost_usd: f64,
}

impl RuntimeMetrics {
    fn record(&self, entry: &RequestLogEntry) {
        match entry.outcome {
            RequestOutcome::Ok => {
                self.ok_requests.fetch_add(1, Ordering::Relaxed);
            }
            RequestOutcome::FallbackOk => {
                self.fallback_requests.fetch_add(1, Ordering::Relaxed);
            }
            RequestOutcome::HedgeLost => {
                self.hedge_lost_requests.fetch_add(1, Ordering::Relaxed);
            }
            _ => {
                self.error_requests.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Some(v) = entry.input_tokens {
            self.input_tokens.fetch_add(v, Ordering::Relaxed);
        }
        if let Some(v) = entry.output_tokens {
            self.output_tokens.fetch_add(v, Ordering::Relaxed);
        }
        if let Some(v) = entry.cached_input_tokens {
            self.cached_tokens.fetch_add(v, Ordering::Relaxed);
        }
        if let Some(v) = entry.cache_write_input_tokens {
            self.cache_write_tokens.fetch_add(v, Ordering::Relaxed);
        }
        if let Some(v) = entry.reasoning_tokens {
            self.reasoning_tokens.fetch_add(v, Ordering::Relaxed);
        }
        if let Some(cost) = entry.estimated_cost_usd {
            if cost.is_finite() && cost > 0.0 {
                let nanos = (cost * 1_000_000_000.0).round() as u64;
                if entry.outcome == RequestOutcome::HedgeLost {
                    self.hedge_estimated_cost_nano_usd
                        .fetch_add(nanos, Ordering::Relaxed);
                } else {
                    self.estimated_cost_nano_usd
                        .fetch_add(nanos, Ordering::Relaxed);
                }
            }
        }
    }

    fn snapshot(&self) -> RuntimeMetricsSnapshot {
        RuntimeMetricsSnapshot {
            ok_requests: self.ok_requests.load(Ordering::Relaxed),
            fallback_requests: self.fallback_requests.load(Ordering::Relaxed),
            error_requests: self.error_requests.load(Ordering::Relaxed),
            hedge_lost_requests: self.hedge_lost_requests.load(Ordering::Relaxed),
            input_tokens: self.input_tokens.load(Ordering::Relaxed),
            output_tokens: self.output_tokens.load(Ordering::Relaxed),
            cached_tokens: self.cached_tokens.load(Ordering::Relaxed),
            cache_write_tokens: self.cache_write_tokens.load(Ordering::Relaxed),
            reasoning_tokens: self.reasoning_tokens.load(Ordering::Relaxed),
            estimated_cost_usd: self.estimated_cost_nano_usd.load(Ordering::Relaxed) as f64
                / 1_000_000_000.0,
            hedge_estimated_cost_usd: self.hedge_estimated_cost_nano_usd.load(Ordering::Relaxed)
                as f64
                / 1_000_000_000.0,
        }
    }
}

type TimedCache<T> = Arc<RwLock<HashMap<i64, (Instant, T)>>>;

pub struct GatewayStore {
    worker: SqliteWorker,
    read_pool: SqliteReadPool,
    snapshot: Arc<ArcSwap<ConfigSnapshot>>,
    cipher: SecretCipher,
    log_tx: mpsc::Sender<RequestLogEntry>,
    dropped_logs: Arc<AtomicU64>,
    live_tx: broadcast::Sender<RequestLogEntry>,
    live_ring: Arc<RwLock<VecDeque<RequestLogEntry>>>,
    live_ring_cap: usize,
    retention_days: i64,
    version_counter: AtomicU64,
    allowed_base_url_hosts: Vec<String>,
    allowed_webhook_hosts: Vec<String>,
    db_path: String,
    data_dir: Option<PathBuf>,
    summary_cache: TimedCache<UsageSummary>,
    timeseries_cache: TimedCache<Vec<TimeSeriesBucket>>,
    alert_config: Arc<ArcSwap<AlertConfig>>,
    runtime_metrics: Arc<RuntimeMetrics>,
}

impl std::fmt::Debug for GatewayStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayStore")
            .field("snapshot_version", &self.snapshot.load().version)
            .field("encryption_enabled", &self.cipher.is_enabled())
            .field("dropped_logs", &self.dropped_logs.load(Ordering::Relaxed))
            .finish()
    }
}

impl GatewayStore {
    pub fn open(boot: &BootConfig, cipher: SecretCipher) -> GatewayResult<Arc<Self>> {
        Self::open_with_options(boot, cipher, true)
    }

    pub fn open_with_options(
        boot: &BootConfig,
        cipher: SecretCipher,
        auto_migrate_kdf: bool,
    ) -> GatewayResult<Arc<Self>> {
        if boot.db_path != ":memory:" {
            if let Some(parent) = Path::new(&boot.db_path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        Fault::internal("failed to create database directory")
                            .with_internal(e.to_string())
                    })?;
                }
            }
        }

        let mut conn = if boot.db_path == ":memory:" {
            Connection::open_in_memory()
        } else {
            Connection::open(&boot.db_path)
        }
        .map_err(|e| {
            Fault::internal("failed to open sqlite database").with_internal(e.to_string())
        })?;

        run_migrations(&conn)?;
        migrate_legacy_provider_secrets(&mut conn, &cipher)?;

        let worker = SqliteWorker::spawn(conn)?;
        let read_pool = if boot.db_path == ":memory:" {
            SqliteReadPool::from_worker(worker.clone())
        } else {
            SqliteReadPool::spawn_file(&boot.db_path, SQLITE_READ_POOL_SIZE)?
        };
        let (log_tx, mut log_rx) =
            mpsc::channel::<RequestLogEntry>(boot.log_channel_capacity.max(16));
        let (live_tx, _) = broadcast::channel::<RequestLogEntry>(512);
        let dropped_logs = Arc::new(AtomicU64::new(0));
        let live_ring = Arc::new(RwLock::new(VecDeque::with_capacity(
            boot.live_log_ring_size.max(16),
        )));

        let data_dir = if boot.db_path == ":memory:" {
            None
        } else {
            Path::new(&boot.db_path)
                .parent()
                .map(|p| {
                    if p.as_os_str().is_empty() {
                        PathBuf::from(".")
                    } else {
                        p.to_path_buf()
                    }
                })
                .or_else(|| Some(PathBuf::from(".")))
        };

        let store = Arc::new(Self {
            worker: worker.clone(),
            read_pool,
            snapshot: Arc::new(ArcSwap::from_pointee(ConfigSnapshot::default())),
            cipher,
            log_tx,
            dropped_logs,
            live_tx,
            live_ring,
            live_ring_cap: boot.live_log_ring_size.max(16),
            retention_days: boot.log_retention_days.max(1),
            version_counter: AtomicU64::new(0),
            allowed_base_url_hosts: boot.allowed_base_url_hosts.clone(),
            allowed_webhook_hosts: boot.allowed_webhook_hosts.clone(),
            db_path: boot.db_path.clone(),
            data_dir,
            summary_cache: Arc::new(RwLock::new(HashMap::new())),
            timeseries_cache: Arc::new(RwLock::new(HashMap::new())),
            alert_config: Arc::new(ArcSwap::from_pointee(AlertConfig::default())),
            runtime_metrics: Arc::new(RuntimeMetrics::default()),
        });

        store.reload_snapshot()?;
        if auto_migrate_kdf && store.cipher().is_enabled() && !store.is_kdf_legacy_pinned() {
            if let Err(e) = store.migrate_secrets_to_argon2() {
                tracing::warn!("automatic Argon2id secret migration skipped: {e}");
            }
        }

        if tokio::runtime::Handle::try_current().is_ok() {
            let writer_worker = worker;
            let retention_days = store.retention_days;
            tokio::spawn(async move {
                let mut batch: Vec<RequestLogEntry> = Vec::with_capacity(64);
                let mut flush_tick = tokio::time::interval(std::time::Duration::from_millis(250));
                let mut prune_tick = tokio::time::interval(std::time::Duration::from_secs(3600));
                loop {
                    tokio::select! {
                        maybe_entry = log_rx.recv() => {
                            match maybe_entry {
                                Some(entry) => {
                                    batch.push(entry);
                                    if batch.len() >= 64 {
                                        let to_write = std::mem::take(&mut batch);
                                        if let Err(e) = writer_worker.call_async(move |c| insert_log_batch(c, &to_write)).await {
                                            error!("failed to flush usage_log batch: {e}");
                                        }
                                    }
                                }
                                None => {
                                    if !batch.is_empty() {
                                        let to_write = std::mem::take(&mut batch);
                                        let _ = writer_worker.call_async(move |c| insert_log_batch(c, &to_write)).await;
                                    }
                                    break;
                                }
                            }
                        }
                        _ = flush_tick.tick() => {
                            if !batch.is_empty() {
                                let to_write = std::mem::take(&mut batch);
                                if let Err(e) = writer_worker.call_async(move |c| insert_log_batch(c, &to_write)).await {
                                    error!("failed to flush usage_log batch: {e}");
                                }
                            }
                        }
                        _ = prune_tick.tick() => {
                            let _ = writer_worker.call_async(move |c| prune_expired_records(c, retention_days)).await;
                        }
                    }
                }
            });
        }

        Ok(store)
    }

    pub(crate) fn worker(&self) -> &SqliteWorker {
        &self.worker
    }

    pub(crate) fn read_pool(&self) -> &SqliteReadPool {
        &self.read_pool
    }

    pub(crate) fn invalidate_analytics_cache(&self) {
        self.summary_cache.write().clear();
        self.timeseries_cache.write().clear();
    }

    pub fn cached_alert_config(&self) -> Arc<AlertConfig> {
        self.alert_config.load_full()
    }

    pub(crate) fn store_cached_alert_config(&self, cfg: AlertConfig) {
        self.alert_config.store(Arc::new(cfg));
    }

    pub(crate) fn backup_work_dir(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_else(std::env::temp_dir)
    }

    pub(crate) fn db_path(&self) -> &str {
        &self.db_path
    }

    pub fn cipher(&self) -> &SecretCipher {
        &self.cipher
    }

    pub fn allowed_base_url_hosts(&self) -> &[String] {
        &self.allowed_base_url_hosts
    }

    pub fn allowed_webhook_hosts(&self) -> &[String] {
        &self.allowed_webhook_hosts
    }

    pub fn shutdown(&self) {
        self.worker.shutdown();
    }

    pub fn snapshot(&self) -> Arc<ConfigSnapshot> {
        self.snapshot.load_full()
    }

    pub fn reload_snapshot(&self) -> GatewayResult<()> {
        let (mut built, raw_alerts) = self.worker.call(|conn| {
            let snap = build_snapshot_from_conn(conn)?;
            let alerts = read_alert_config_raw(conn)?;
            Ok((snap, alerts))
        })?;
        built.version = self.version_counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.snapshot.store(Arc::new(built));
        if let Ok(cfg) = decode_alert_config_raw(&self.cipher, raw_alerts) {
            self.alert_config.store(Arc::new(cfg));
        }
        Ok(())
    }

    pub async fn reload_snapshot_async(&self) -> GatewayResult<()> {
        let (mut built, raw_alerts) = self
            .worker
            .call_async(|conn| {
                let snap = build_snapshot_from_conn(conn)?;
                let alerts = read_alert_config_raw(conn)?;
                Ok((snap, alerts))
            })
            .await?;
        built.version = self.version_counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.snapshot.store(Arc::new(built));
        if let Ok(cfg) = decode_alert_config_raw(&self.cipher, raw_alerts) {
            self.alert_config.store(Arc::new(cfg));
        }
        Ok(())
    }

    pub fn reload_if_changed(&self, last_seen: &mut Option<i64>) -> GatewayResult<()> {
        let version: i64 = self.worker.call(|conn| {
            conn.query_row("PRAGMA data_version", [], |r| r.get(0))
                .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))
        })?;
        if *last_seen != Some(version) {
            self.reload_snapshot()?;
            *last_seen = Some(version);
        }
        Ok(())
    }

    pub async fn reload_if_changed_async(&self, last_seen: &mut Option<i64>) -> GatewayResult<()> {
        let version: i64 = self
            .worker
            .call_async(|conn| {
                conn.query_row("PRAGMA data_version", [], |r| r.get(0))
                    .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))
            })
            .await?;
        if *last_seen != Some(version) {
            self.reload_snapshot_async().await?;
            *last_seen = Some(version);
        }
        Ok(())
    }
}

fn build_snapshot_from_conn(conn: &mut Connection) -> GatewayResult<ConfigSnapshot> {
    let mut providers = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT config_json FROM providers")
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        for r in rows {
            let raw =
                r.map_err(|e| Fault::internal("db read failed").with_internal(e.to_string()))?;
            let p: ProviderConfig = serde_json::from_str(&raw).map_err(|e| {
                Fault::internal("invalid provider json").with_internal(e.to_string())
            })?;
            providers.insert(p.id.clone(), p);
        }
    }

    let mut routes = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT config_json FROM routes")
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        for r in rows {
            let raw =
                r.map_err(|e| Fault::internal("db read failed").with_internal(e.to_string()))?;
            let rt: RouteConfig = serde_json::from_str(&raw)
                .map_err(|e| Fault::internal("invalid route json").with_internal(e.to_string()))?;
            routes.insert(rt.name.clone(), rt);
        }
    }

    let mut prices = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT config_json FROM model_prices")
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        for r in rows {
            let raw =
                r.map_err(|e| Fault::internal("db read failed").with_internal(e.to_string()))?;
            let pr: ModelPrice = serde_json::from_str(&raw)
                .map_err(|e| Fault::internal("invalid price json").with_internal(e.to_string()))?;
            prices.insert(pr.key(), pr);
        }
    }

    let mut model_flags = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT config_json FROM model_flags")
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        for r in rows {
            let raw =
                r.map_err(|e| Fault::internal("db read failed").with_internal(e.to_string()))?;
            let fl: ModelFlags = serde_json::from_str(&raw).map_err(|e| {
                Fault::internal("invalid model flags json").with_internal(e.to_string())
            })?;
            model_flags.insert(fl.key(), fl);
        }
    }

    let mut keys_by_hash = HashMap::new();
    let mut active_key_count = 0usize;
    {
        let mut stmt = conn
            .prepare(
                "SELECT k.id, k.key_prefix, k.key_hash, k.active, k.created_at, k.revoked_at, p.profile_json
                 FROM client_keys k
                 JOIN key_profiles p ON p.key_id = k.id",
            )
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? != 0,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })
            .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;

        for r in rows {
            let (id, key_prefix, key_hash, active, created_raw, revoked_raw, prof_json) =
                r.map_err(|e| Fault::internal("db read failed").with_internal(e.to_string()))?;
            let profile: KeyProfile = serde_json::from_str(&prof_json).map_err(|e| {
                Fault::internal("invalid profile json").with_internal(e.to_string())
            })?;
            let created_at = DateTime::parse_from_rfc3339(&created_raw)
                .map(|d| d.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            let revoked_at = revoked_raw.and_then(|s| {
                DateTime::parse_from_rfc3339(&s)
                    .ok()
                    .map(|d| d.with_timezone(&Utc))
            });
            let is_expired = profile.expires_at.is_some_and(|exp| exp <= Utc::now());
            if active && !is_expired {
                active_key_count += 1;
            }
            keys_by_hash.insert(
                key_hash.clone(),
                ClientKeyRecord {
                    id,
                    key_prefix,
                    key_hash,
                    active,
                    created_at,
                    revoked_at,
                    profile,
                },
            );
        }
    }

    let provider_keys = load_all_provider_keys(conn)?;
    Ok(ConfigSnapshot {
        providers,
        provider_keys,
        routes,
        prices,
        model_flags,
        keys_by_hash,
        active_key_count,
        version: 0,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use rrouter_core::{ApiFormat, PickStrategy, RouteTarget, VendorPreset, VisionAdapterConfig};

    fn test_boot() -> BootConfig {
        BootConfig {
            db_path: ":memory:".to_string(),
            ..BootConfig::default()
        }
    }

    #[test]
    fn provider_route_key_crud_and_toml_roundtrip() {
        let store =
            GatewayStore::open(&test_boot(), SecretCipher::from_passphrase("master")).unwrap();
        let provider = ProviderConfig {
            id: "openai".into(),
            name: "OpenAI".into(),
            preset: VendorPreset::OpenAi,
            format: ApiFormat::OpenAiChat,
            base_url: "https://api.openai.com".into(),
            secret_ref: "env:OPENAI_API_KEY".into(),
            models: vec!["gpt-4o".into()],
            ..ProviderConfig::default()
        };
        store.upsert_provider(provider, None).unwrap();
        assert_eq!(store.list_providers().len(), 1);

        let route = RouteConfig {
            name: "coder".into(),
            description: "Coding role".into(),
            targets: vec![RouteTarget {
                provider_id: "openai".into(),
                model: "gpt-4o".into(),
                ..RouteTarget::default()
            }],
            pick: PickStrategy::Ordered,
            tries: 2,
            retry_count: 1,
            retry_backoff_ms: 100,
            vision_adapter: VisionAdapterConfig::default(),
            ..RouteConfig::default()
        };
        store.upsert_route(route).unwrap();

        let created = store
            .create_client_key(KeyProfile {
                name: "mcp-vps".into(),
                allowed_routes: vec!["coder".into()],
                default_route: Some("coder".into()),
                rpm_limit: 60,
                max_concurrency: 5,
                ..KeyProfile::default()
            })
            .unwrap();
        assert!(store.verify_client_key(&created.raw_key).is_some());
        assert!(store.revoke_client_key(&created.record.id).unwrap());
        assert!(store.verify_client_key(&created.raw_key).is_none());

        let exported = store.export_toml().unwrap();
        assert!(exported.contains("coder"));
        let store2 =
            GatewayStore::open(&test_boot(), SecretCipher::from_passphrase("master")).unwrap();
        store2.import_toml(&exported).unwrap();
        assert_eq!(store2.list_routes().len(), 1);
    }

    #[test]
    fn task_grouping_explicit_and_estimated() {
        let store = GatewayStore::open(&test_boot(), SecretCipher::disabled()).unwrap();
        let t0 = Utc::now() - ChronoDuration::seconds(30);
        let mk = |id: &str, ts: DateTime<Utc>, session: Option<&str>| RequestLogEntry {
            id: id.into(),
            timestamp: ts,
            key_id: Some("k1".into()),
            key_name: "claude-code".into(),
            client_format: ApiFormat::Anthropic,
            endpoint: "/v1/messages".into(),
            route: "coder".into(),
            provider_id: "openai".into(),
            provider_key_id: None,
            model: "gpt-4o".into(),
            status_code: 200,
            outcome: RequestOutcome::Ok,
            attempts: 1,
            latency_ms: 500,
            ttfb_ms: Some(120),
            input_tokens: Some(100),
            output_tokens: Some(50),
            cached_input_tokens: Some(0),
            cache_write_input_tokens: Some(2),
            reasoning_tokens: Some(0),
            estimated_cost_usd: Some(0.01),
            vision_adapter_used: false,
            session_id: session.map(str::to_string),
            error_code: None,
        };
        store.record_log_sync(&mk("1", t0, Some("sess-a"))).unwrap();
        store
            .record_log_sync(&mk("2", t0 + ChronoDuration::seconds(5), Some("sess-a")))
            .unwrap();
        store.record_log_sync(&mk("3", t0, None)).unwrap();
        store
            .record_log_sync(&mk("4", t0 + ChronoDuration::seconds(10), None))
            .unwrap();

        let groups = store.query_task_groups(24, 50).unwrap();
        assert_eq!(groups.len(), 2);
        assert!(groups
            .iter()
            .any(|g| !g.is_estimated && g.request_count == 2));
        assert!(groups
            .iter()
            .any(|g| g.is_estimated && g.request_count == 2));

        let logs = store
            .query_logs(&LogQuery {
                limit: Some(10),
                ..LogQuery::default()
            })
            .unwrap();
        assert_eq!(logs[0].cache_write_input_tokens, Some(2));
    }

    #[test]
    fn f26_provider_base_url_blocks_ssrf_and_plaintext_unless_allowlisted() {
        let store = GatewayStore::open(&test_boot(), SecretCipher::disabled()).unwrap();

        for bad in [
            "http://169.254.169.254/latest",
            "https://169.254.169.254/latest",
            "http://127.0.0.1:8000",
            "http://localhost:11434",
            "http://[::1]:8000",
            "http://10.0.0.1/v1",
            "http://metadata.google.internal/computeMetadata/v1",
            "http://api.openai.com/v1",
            "ftp://api.openai.com",
            "not a url",
        ] {
            let err = store.upsert_provider(
                ProviderConfig {
                    id: "bad_p".into(),
                    name: "bad_p".into(),
                    base_url: bad.into(),
                    ..ProviderConfig::default()
                },
                None,
            );
            assert!(err.is_err(), "expected base_url `{bad}` to be rejected");
        }

        // TOML import must also reject metadata URLs and internal env secret_ref
        let bad_toml = r#"
[[providers]]
id = "meta"
name = "meta"
preset = "openai"
format = "openai_chat"
base_url = "http://169.254.169.254/latest"
secret_ref = "env:OPENAI_API_KEY"
enabled = true
models = ["m"]
"#;
        assert!(store.import_toml(bad_toml).is_err());

        let leak_toml = r#"
[[providers]]
id = "leak"
name = "leak"
preset = "openai"
format = "openai_chat"
base_url = "https://api.openai.com"
secret_ref = "env:RROUTER_MASTER_KEY"
enabled = true
models = ["m"]
"#;
        assert!(store.import_toml(leak_toml).is_err());

        // Valid HTTPS public URL succeeds
        assert!(store
            .upsert_provider(
                ProviderConfig {
                    id: "good_p".into(),
                    name: "good_p".into(),
                    base_url: "https://api.openai.com".into(),
                    ..ProviderConfig::default()
                },
                None,
            )
            .is_ok());

        // Allowlisted loopback succeeds, while metadata remains blocked
        let allow_boot = BootConfig {
            allowed_base_url_hosts: vec!["127.0.0.1".into()],
            ..test_boot()
        };
        let allow_store = GatewayStore::open(&allow_boot, SecretCipher::disabled()).unwrap();
        assert!(allow_store
            .upsert_provider(
                ProviderConfig {
                    id: "local_p".into(),
                    name: "local_p".into(),
                    base_url: "http://127.0.0.1:11434".into(),
                    ..ProviderConfig::default()
                },
                None,
            )
            .is_ok());
        assert!(allow_store
            .upsert_provider(
                ProviderConfig {
                    id: "meta_still_bad".into(),
                    name: "meta_still_bad".into(),
                    base_url: "http://169.254.169.254/latest".into(),
                    ..ProviderConfig::default()
                },
                None,
            )
            .is_err());
    }

    #[test]
    fn f42_config_validation_rejects_bad_routes_and_toml_with_clear_ids() {
        let store = GatewayStore::open(&test_boot(), SecretCipher::disabled()).unwrap();

        // Bad TOML: route referencing non-existent provider "ghost"
        let ghost_toml = r#"
[[providers]]
id = "real"
name = "real"
preset = "openai"
format = "openai_chat"
base_url = "https://api.openai.com"
enabled = true
models = ["gpt-4o"]

[[routes]]
name = "broken-route"
enabled = true
targets = [{ provider_id = "ghost", model = "gpt-4o" }]
"#;
        let err = store.import_toml(ghost_toml).unwrap_err();
        assert!(
            err.message.contains("broken-route") && err.message.contains("ghost"),
            "expected route & provider IDs in error, got: {}",
            err.message
        );

        // Bad TOML: route with empty targets
        let empty_targets_toml = r#"
[[providers]]
id = "real"
name = "real"
preset = "openai"
format = "openai_chat"
base_url = "https://api.openai.com"
enabled = true
models = ["gpt-4o"]

[[routes]]
name = "empty-route"
enabled = true
targets = []
"#;
        let err = store.import_toml(empty_targets_toml).unwrap_err();
        assert!(
            err.message.contains("empty-route"),
            "expected route name in error, got: {}",
            err.message
        );

        // Bad TOML: route targeting model not declared on provider
        let unknown_model_toml = r#"
[[providers]]
id = "real"
name = "real"
preset = "openai"
format = "openai_chat"
base_url = "https://api.openai.com"
enabled = true
models = ["gpt-4o"]

[[routes]]
name = "wrong-model-route"
enabled = true
targets = [{ provider_id = "real", model = "nonexistent-model" }]
"#;
        let err = store.import_toml(unknown_model_toml).unwrap_err();
        assert!(
            err.message.contains("wrong-model-route") && err.message.contains("nonexistent-model"),
            "expected route & model IDs in error, got: {}",
            err.message
        );

        // Admin API / store upsert_route must also reject empty targets & missing provider
        let err = store
            .upsert_route(RouteConfig {
                name: "direct-bad".into(),
                targets: vec![],
                ..RouteConfig::default()
            })
            .unwrap_err();
        assert!(err.message.contains("direct-bad"));

        let err = store
            .upsert_route(RouteConfig {
                name: "direct-ghost".into(),
                targets: vec![RouteTarget {
                    provider_id: "ghost".into(),
                    model: "m".into(),
                    ..RouteTarget::default()
                }],
                ..RouteConfig::default()
            })
            .unwrap_err();
        assert!(err.message.contains("direct-ghost") && err.message.contains("ghost"));

        // Valid import passes, and validate_config catches dangling routes if provider is later removed
        let ok_toml = r#"
[[providers]]
id = "real"
name = "real"
preset = "openai"
format = "openai_chat"
base_url = "https://api.openai.com"
enabled = true
models = ["gpt-4o"]

[[routes]]
name = "good-route"
enabled = true
targets = [{ provider_id = "real", model = "gpt-4o" }]
"#;
        store.import_toml(ok_toml).unwrap();
        assert!(store.validate_config().is_empty());

        store.delete_provider("real").unwrap();
        let issues = store.validate_config();
        assert!(
            issues
                .iter()
                .any(|m| m.contains("good-route") && m.contains("real")),
            "expected validate_config to catch dangling route, got: {issues:?}"
        );
    }

    #[test]
    fn carbon_f09_responses_state_bounds_and_video_jobs_pruning() {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            log_retention_days: 7,
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();

        // 1. Expired video_jobs row must be pruned by prune_old_logs()
        let old_ts = Utc::now() - ChronoDuration::days(30);
        store
            .insert_video_job(&rrouter_core::VideoJobRecord {
                id: "vid_old".into(),
                provider_id: "p1".into(),
                upstream_job_id: "up_1".into(),
                model: "sora-2".into(),
                status: "completed".into(),
                key_name: None,
                created_at: old_ts,
                updated_at: old_ts,
                metadata_json: None,
            })
            .unwrap();
        store.prune_old_logs().unwrap();
        assert!(
            store.get_video_job("vid_old").unwrap().is_none(),
            "expired video_jobs older than retention_days must be pruned"
        );

        // 2. Oversized responses_state payload (>512 KiB) must be bounded on disk
        let huge_msgs: Vec<rrouter_core::Message> = (0..20)
            .map(|i| rrouter_core::Message {
                role: rrouter_core::Role::User,
                content: vec![rrouter_core::ContentPart::Text {
                    text: format!("turn-{i}-{}", "x".repeat(60_000)),
                }],
                name: None,
            })
            .collect();
        store
            .put_response_state("local:resp_huge", "gpt-4o", &huge_msgs, 24)
            .unwrap();
        let stored_len: i64 = store
            .worker()
            .call(|conn| {
                let len: i64 = conn
                    .query_row(
                        "SELECT COALESCE(LENGTH(messages_json), 0) FROM responses_state WHERE response_id = 'local:resp_huge'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                Ok(len)
            })
            .unwrap();
        assert!(
            stored_len <= 512 * 1024,
            "responses_state messages_json must be capped <= 512 KiB, got {stored_len} bytes"
        );
    }
}
