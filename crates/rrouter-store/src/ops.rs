use chrono::{DateTime, Utc};
use rrouter_core::{Fault, GatewayResult, ProviderConfig, RequestLogEntry};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::crypto::SecretCipher;
use crate::migrations::{run_migrations, CURRENT_SCHEMA_VERSION};
use crate::provider_keys::migrate_legacy_provider_secrets;
use crate::store::{GatewayStore, LogQuery};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: String,
    pub timestamp: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_addr: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuditQuery {
    pub limit: Option<usize>,
    pub offset: Option<usize>,
    pub action: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AlertConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_url: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_bot_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_chat_id: Option<String>,
    #[serde(default = "default_true")]
    pub on_key_disabled: bool,
    #[serde(default = "default_true")]
    pub on_budget_warning: bool,
    #[serde(default = "default_true")]
    pub on_provider_unhealthy: bool,
}

fn default_true() -> bool {
    true
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            webhook_url: std::env::var("RROUTER_WEBHOOK_URL")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            telegram_bot_token: std::env::var("RROUTER_TELEGRAM_BOT_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            telegram_chat_id: std::env::var("RROUTER_TELEGRAM_CHAT_ID")
                .ok()
                .filter(|s| !s.trim().is_empty()),
            on_key_disabled: true,
            on_budget_warning: true,
            on_provider_unhealthy: true,
        }
    }
}

impl std::fmt::Debug for AlertConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertConfig")
            .field("webhook_url", &self.webhook_url)
            .field(
                "telegram_bot_token",
                &self.telegram_bot_token.as_ref().map(|_| "<redacted>"),
            )
            .field("telegram_chat_id", &self.telegram_chat_id)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AlertConfigView {
    pub webhook_url: Option<String>,
    pub telegram_bot_token_configured: bool,
    pub telegram_chat_id: Option<String>,
    pub on_key_disabled: bool,
    pub on_budget_warning: bool,
    pub on_provider_unhealthy: bool,
}

fn csv_escape(val: &str) -> String {
    let safe = if val.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{val}")
    } else {
        val.to_string()
    };
    if safe.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

pub fn format_logs_as_csv(entries: &[RequestLogEntry]) -> String {
    let mut out = String::from(
        "id,timestamp,key_name,client_format,endpoint,route,provider_id,provider_key_id,model,status_code,outcome,attempts,latency_ms,ttfb_ms,input_tokens,output_tokens,cached_input_tokens,cache_write_input_tokens,reasoning_tokens,estimated_cost_usd,vision_adapter_used,session_id,error_code\n",
    );
    for e in entries {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            csv_escape(&e.id),
            csv_escape(&e.timestamp.to_rfc3339()),
            csv_escape(&e.key_name),
            csv_escape(e.client_format.as_str()),
            csv_escape(&e.endpoint),
            csv_escape(&e.route),
            csv_escape(&e.provider_id),
            csv_escape(e.provider_key_id.as_deref().unwrap_or("")),
            csv_escape(&e.model),
            e.status_code,
            csv_escape(e.outcome.as_str()),
            e.attempts,
            e.latency_ms,
            e.ttfb_ms.map(|v| v.to_string()).unwrap_or_default(),
            e.input_tokens.map(|v| v.to_string()).unwrap_or_default(),
            e.output_tokens.map(|v| v.to_string()).unwrap_or_default(),
            e.cached_input_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.cache_write_input_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.reasoning_tokens
                .map(|v| v.to_string())
                .unwrap_or_default(),
            e.estimated_cost_usd
                .map(|v| format!("{v:.8}"))
                .unwrap_or_default(),
            if e.vision_adapter_used { "1" } else { "0" },
            csv_escape(e.session_id.as_deref().unwrap_or("")),
            csv_escape(e.error_code.as_deref().unwrap_or("")),
        ));
    }
    out
}

fn query_audit_rows(conn: &Connection, q: &AuditQuery) -> GatewayResult<Vec<AuditLogEntry>> {
    let limit = q.limit.unwrap_or(100).min(1000) as i64;
    let offset = q.offset.unwrap_or(0) as i64;
    let mut sql = String::from(
        "SELECT id, timestamp, actor, action, target, detail, ip_addr
         FROM audit_log WHERE 1=1",
    );
    let mut dyn_params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
    if let Some(ref act) = q.action {
        sql.push_str(" AND action = ?");
        dyn_params.push(Box::new(act.clone()));
    }
    sql.push_str(" ORDER BY timestamp DESC LIMIT ? OFFSET ?");
    dyn_params.push(Box::new(limit));
    dyn_params.push(Box::new(offset));

    let refs: Vec<&dyn rusqlite::ToSql> = dyn_params.iter().map(|p| p.as_ref()).collect();
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| Fault::internal("audit query failed").with_internal(e.to_string()))?;
    let rows = stmt
        .query_map(refs.as_slice(), |row| {
            let ts_raw: String = row.get(1)?;
            Ok(AuditLogEntry {
                id: row.get(0)?,
                timestamp: DateTime::parse_from_rfc3339(&ts_raw)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                actor: row.get(2)?,
                action: row.get(3)?,
                target: row.get(4)?,
                detail: row.get(5)?,
                ip_addr: row.get(6)?,
            })
        })
        .map_err(|e| Fault::internal("audit query failed").with_internal(e.to_string()))?;

    let mut out = Vec::new();
    for r in rows {
        out.push(
            r.map_err(|e| Fault::internal("audit row read failed").with_internal(e.to_string()))?,
        );
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SecretMigrationReport {
    pub migrated_keys: usize,
    pub migrated_settings: usize,
    pub backup_path: Option<PathBuf>,
}

pub struct TempBackupFile {
    path: PathBuf,
    len: u64,
}

impl TempBackupFile {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for TempBackupFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let wal = PathBuf::from(format!("{}-wal", self.path.display()));
        let shm = PathBuf::from(format!("{}-shm", self.path.display()));
        let _ = std::fs::remove_file(wal);
        let _ = std::fs::remove_file(shm);
    }
}

fn set_file_mode_0600(path: &Path) -> GatewayResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            Fault::internal("failed to set 0600 permissions on backup file")
                .with_internal(e.to_string())
        })?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn disable_trusted_schema(conn: &Connection) -> GatewayResult<()> {
    conn.set_db_config(
        rusqlite::config::DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA,
        false,
    )
    .map_err(|e| {
        Fault::internal("failed to disable SQLite trusted_schema").with_internal(e.to_string())
    })?;
    Ok(())
}

fn validate_restore_source(
    src: &Path,
    cipher: &SecretCipher,
    allowed_base_url_hosts: &[String],
    allowed_webhook_hosts: &[String],
) -> GatewayResult<()> {
    let check_conn = Connection::open_with_flags(
        src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| Fault::bad_request(format!("cannot open backup sqlite file: {e}")))?;
    disable_trusted_schema(&check_conn)?;

    let integrity: String = check_conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| Fault::bad_request(format!("corrupted sqlite backup file: {e}")))?;
    if integrity.to_lowercase() != "ok" {
        return Err(Fault::bad_request(format!(
            "sqlite backup failed integrity check: {integrity}"
        )));
    }

    // Reject any non-table/non-index schema objects (VIEW, TRIGGER) and any virtual tables
    {
        let mut stmt = check_conn
            .prepare("SELECT type, name, COALESCE(sql, '') FROM sqlite_master")
            .map_err(|e| Fault::bad_request(format!("cannot inspect backup sqlite_master: {e}")))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| Fault::bad_request(format!("cannot scan backup sqlite_master: {e}")))?;
        for row in rows {
            let (obj_type, obj_name, sql) =
                row.map_err(|e| Fault::bad_request(format!("corrupt sqlite_master row: {e}")))?;
            let ty = obj_type.to_ascii_lowercase();
            if ty != "table" && ty != "index" {
                return Err(Fault::bad_request(format!(
                    "invalid backup file: disallowed SQLite object `{obj_name}` of type `{obj_type}`"
                )));
            }
            if ty == "table"
                && sql
                    .trim_start()
                    .to_ascii_uppercase()
                    .starts_with("CREATE VIRTUAL TABLE")
            {
                return Err(Fault::bad_request(format!(
                    "invalid backup file: virtual table `{obj_name}` is not allowed"
                )));
            }
        }
    }

    let has_schema_table: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_version'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| Fault::bad_request(format!("cannot inspect backup schema: {e}")))?;
    if has_schema_table == 0 {
        return Err(Fault::bad_request(
            "invalid backup file: missing schema_version table",
        ));
    }

    let version: i64 = check_conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |r| r.get(0),
        )
        .map_err(|e| Fault::bad_request(format!("cannot read backup schema_version: {e}")))?;
    if version <= 0 {
        return Err(Fault::bad_request(
            "invalid backup file: empty schema_version",
        ));
    }
    if version > CURRENT_SCHEMA_VERSION {
        return Err(Fault::bad_request(format!(
            "incompatible backup schema version v{version}: this gateway supports up to v{CURRENT_SCHEMA_VERSION}"
        )));
    }

    // Verify all encrypted secrets in backup can be decrypted with the current master key
    let has_provider_keys: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='provider_keys'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if has_provider_keys > 0 {
        let mut stmt = check_conn
            .prepare("SELECT provider_id, label, secret_ref FROM provider_keys")
            .map_err(|e| Fault::bad_request(format!("cannot read backup provider_keys: {e}")))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| Fault::bad_request(format!("cannot scan backup provider_keys: {e}")))?;
        for row in rows {
            let (pid, label, sref) =
                row.map_err(|e| Fault::bad_request(format!("corrupted provider_keys row: {e}")))?;
            if !sref.trim().is_empty() {
                cipher.validate_ref(&sref).map_err(|e| {
                    Fault::bad_request(format!(
                        "invalid backup secret_ref for provider `{pid}` key `{label}`: {}",
                        e.message
                    ))
                })?;
            }
            if sref.trim().starts_with("enc") {
                cipher.resolve(&sref).map_err(|e| {
                    Fault::bad_request(format!(
                        "backup master key mismatch for provider `{pid}` key `{label}`: {}",
                        e.message
                    ))
                })?;
            }
        }
    }

    let has_providers: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='providers'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if has_providers > 0 {
        let mut stmt = check_conn
            .prepare("SELECT id, config_json FROM providers")
            .map_err(|e| Fault::bad_request(format!("cannot read backup providers: {e}")))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| Fault::bad_request(format!("cannot scan backup providers: {e}")))?;
        for row in rows {
            let (pid, raw_cfg) =
                row.map_err(|e| Fault::bad_request(format!("corrupted providers row: {e}")))?;
            let cfg: ProviderConfig = serde_json::from_str(&raw_cfg).map_err(|e| {
                Fault::bad_request(format!(
                    "invalid provider `{pid}` config_json in backup: {e}"
                ))
            })?;
            rrouter_core::validate_provider_base_url(&cfg.base_url, allowed_base_url_hosts)
                .map_err(|e| {
                    Fault::bad_request(format!(
                        "invalid backup provider `{pid}` base_url: {}",
                        e.message
                    ))
                })?;
            if !cfg.secret_ref.trim().is_empty() {
                cipher.validate_ref(&cfg.secret_ref).map_err(|e| {
                    Fault::bad_request(format!(
                        "invalid backup secret_ref for provider `{pid}`: {}",
                        e.message
                    ))
                })?;
            }
            if cfg.secret_ref.trim().starts_with("enc") {
                cipher.resolve(&cfg.secret_ref).map_err(|e| {
                    Fault::bad_request(format!(
                        "backup master key mismatch for provider `{pid}`: {}",
                        e.message
                    ))
                })?;
            }
        }
    }

    let has_settings: i64 = check_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if has_settings > 0 {
        if let Some(raw_alerts) = read_alert_config_raw(&check_conn)? {
            let cfg: AlertConfig = serde_json::from_str(&raw_alerts).map_err(|e| {
                Fault::bad_request(format!("invalid alerts config in backup settings: {e}"))
            })?;
            if let Some(ref url) = cfg.webhook_url {
                let trimmed = url.trim();
                if !trimmed.is_empty() {
                    rrouter_core::validate_outbound_url(
                        trimmed,
                        allowed_webhook_hosts,
                        "webhook_url",
                        "allowed_webhook_hosts",
                    )
                    .map_err(|e| {
                        Fault::bad_request(format!(
                            "invalid backup alerts webhook_url: {}",
                            e.message
                        ))
                    })?;
                }
            }
            if let Some(ref tok) = cfg.telegram_bot_token {
                let trimmed = tok.trim();
                if !trimmed.is_empty() {
                    if trimmed.starts_with("enc:") {
                        let resolved = cipher.resolve(trimmed).map_err(|e| {
                            Fault::bad_request(format!(
                                "backup master key mismatch for alerts telegram_bot_token: {}",
                                e.message
                            ))
                        })?;
                        if let Some(plain) = resolved {
                            rrouter_core::validate_telegram_bot_token(&plain)?;
                        }
                    } else {
                        rrouter_core::validate_telegram_bot_token(trimmed)?;
                    }
                }
            }
        }
    }

    Ok(())
}

pub(crate) fn read_alert_config_raw(conn: &Connection) -> GatewayResult<Option<String>> {
    conn.query_row(
        "SELECT value_json FROM settings WHERE key = 'alerts'",
        [],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| Fault::internal("settings read failed").with_internal(e.to_string()))
}

pub(crate) fn decode_alert_config_raw(
    cipher: &crate::crypto::SecretCipher,
    raw_opt: Option<String>,
) -> GatewayResult<AlertConfig> {
    let Some(raw) = raw_opt else {
        return Ok(AlertConfig::default());
    };
    let mut cfg: AlertConfig = serde_json::from_str(&raw)
        .map_err(|e| Fault::internal("invalid alerts json").with_internal(e.to_string()))?;
    if let Some(ref tok) = cfg.telegram_bot_token {
        if tok.starts_with("enc:") {
            match cipher.resolve(tok) {
                Ok(Some(dec)) => cfg.telegram_bot_token = Some(dec),
                Ok(None) => cfg.telegram_bot_token = None,
                Err(e) => {
                    tracing::warn!(
                        "failed to decrypt alerts telegram_bot_token; clearing token fail-closed: {}",
                        e.message
                    );
                    cfg.telegram_bot_token = None;
                }
            }
        }
    }
    Ok(cfg)
}

impl GatewayStore {
    pub fn record_audit(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        detail: Option<&str>,
        ip_addr: Option<&str>,
    ) {
        let id = uuid::Uuid::new_v4().to_string();
        let ts = Utc::now().to_rfc3339();
        let actor = actor.to_string();
        let action = action.to_string();
        let target = target.to_string();
        let detail = detail.map(str::to_string);
        let ip_addr = ip_addr.map(str::to_string);

        self.worker().dispatch(move |conn| {
            let _ = conn.execute(
                "INSERT INTO audit_log (id, timestamp, actor, action, target, detail, ip_addr)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, ts, actor, action, target, detail, ip_addr],
            );
        });
    }

    pub fn query_audit_logs(&self, q: &AuditQuery) -> GatewayResult<Vec<AuditLogEntry>> {
        let qc = q.clone();
        self.worker().call(move |conn| query_audit_rows(conn, &qc))
    }

    pub async fn query_audit_logs_async(&self, q: AuditQuery) -> GatewayResult<Vec<AuditLogEntry>> {
        self.read_pool()
            .call_async(move |conn| query_audit_rows(conn, &q))
            .await
    }

    pub async fn export_logs_csv_async(&self, q: LogQuery) -> GatewayResult<String> {
        let rows = self.query_logs_async(q).await?;
        Ok(format_logs_as_csv(&rows))
    }

    fn decode_alert_config(&self, raw_opt: Option<String>) -> GatewayResult<AlertConfig> {
        decode_alert_config_raw(self.cipher(), raw_opt)
    }

    fn alert_config_to_view(cfg: AlertConfig) -> AlertConfigView {
        AlertConfigView {
            webhook_url: cfg.webhook_url,
            telegram_bot_token_configured: cfg
                .telegram_bot_token
                .as_ref()
                .is_some_and(|s| !s.trim().is_empty()),
            telegram_chat_id: cfg.telegram_chat_id,
            on_key_disabled: cfg.on_key_disabled,
            on_budget_warning: cfg.on_budget_warning,
            on_provider_unhealthy: cfg.on_provider_unhealthy,
        }
    }

    pub fn get_alert_config(&self) -> GatewayResult<AlertConfig> {
        let raw_opt = self.read_pool().call(|conn| read_alert_config_raw(conn))?;
        self.decode_alert_config(raw_opt)
    }

    pub async fn get_alert_config_async(&self) -> GatewayResult<AlertConfig> {
        let raw_opt = self
            .read_pool()
            .call_async(|conn| read_alert_config_raw(conn))
            .await?;
        self.decode_alert_config(raw_opt)
    }

    pub fn get_alert_config_view(&self) -> GatewayResult<AlertConfigView> {
        Ok(Self::alert_config_to_view(self.get_alert_config()?))
    }

    pub async fn get_alert_config_view_async(&self) -> GatewayResult<AlertConfigView> {
        Ok(Self::alert_config_to_view(
            self.get_alert_config_async().await?,
        ))
    }

    fn prepare_alert_config_json(
        &self,
        mut cfg: AlertConfig,
        prev_token: Option<String>,
    ) -> GatewayResult<String> {
        if let Some(ref url) = cfg.webhook_url {
            let trimmed = url.trim();
            if trimmed.is_empty() {
                cfg.webhook_url = None;
            } else {
                rrouter_core::validate_outbound_url(
                    trimmed,
                    self.allowed_webhook_hosts(),
                    "webhook_url",
                    "allowed_webhook_hosts",
                )?;
                cfg.webhook_url = Some(trimmed.to_string());
            }
        }
        if cfg.telegram_bot_token.is_none() {
            cfg.telegram_bot_token = prev_token;
        }
        if let Some(ref tok) = cfg.telegram_bot_token {
            let trimmed = tok.trim();
            if trimmed.is_empty() {
                cfg.telegram_bot_token = None;
            } else if !trimmed.starts_with("enc:") {
                rrouter_core::validate_telegram_bot_token(trimmed)?;
                if !self.cipher().is_enabled() {
                    return Err(Fault::bad_request(
                        "encrypted secrets are disabled: set RROUTER_MASTER_KEY before storing telegram_bot_token",
                    ));
                }
                cfg.telegram_bot_token = Some(self.cipher().encrypt(trimmed)?);
            }
        }
        serde_json::to_string(&cfg).map_err(|e| {
            Fault::internal("serialize alert config failed").with_internal(e.to_string())
        })
    }

    pub fn set_alert_config(&self, cfg: AlertConfig) -> GatewayResult<AlertConfigView> {
        let prev = if cfg.telegram_bot_token.is_none() {
            self.get_alert_config()
                .ok()
                .and_then(|c| c.telegram_bot_token)
        } else {
            None
        };
        let json = self.prepare_alert_config_json(cfg, prev)?;
        let now = Utc::now().to_rfc3339();
        let saved = self.decode_alert_config(Some(json.clone()))?;
        self.worker().call(move |conn| {
            conn.execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES ('alerts', ?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                params![json, now],
            )
            .map_err(|e| Fault::internal("failed to save alert config").with_internal(e.to_string()))?;
            Ok(())
        })?;
        self.store_cached_alert_config(saved.clone());
        Ok(Self::alert_config_to_view(saved))
    }

    pub async fn set_alert_config_async(&self, cfg: AlertConfig) -> GatewayResult<AlertConfigView> {
        let prev = if cfg.telegram_bot_token.is_none() {
            self.get_alert_config_async()
                .await
                .ok()
                .and_then(|c| c.telegram_bot_token)
        } else {
            None
        };
        let json = self.prepare_alert_config_json(cfg, prev)?;
        let saved = self.decode_alert_config(Some(json.clone()))?;
        let now = Utc::now().to_rfc3339();
        self.worker()
            .call_async(move |conn| {
                conn.execute(
                    "INSERT INTO settings (key, value_json, updated_at) VALUES ('alerts', ?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                    params![json, now],
                )
                .map_err(|e| {
                    Fault::internal("failed to save alert config").with_internal(e.to_string())
                })?;
                Ok(())
            })
            .await?;
        self.store_cached_alert_config(saved.clone());
        Ok(Self::alert_config_to_view(saved))
    }

    pub fn backup_to_file(&self, dest: &Path) -> GatewayResult<()> {
        if dest.exists() {
            std::fs::remove_file(dest).map_err(|e| {
                Fault::bad_request(format!("cannot overwrite existing backup path: {e}"))
            })?;
        }
        if let Some(parent) = dest.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    Fault::internal("failed to create backup directory")
                        .with_internal(e.to_string())
                })?;
            }
        }
        let dest_str = dest.to_string_lossy().into_owned();
        let res = self.worker().call(move |conn| {
            conn.execute("VACUUM INTO ?1", params![dest_str])
                .map_err(|e| {
                    Fault::internal("sqlite online backup failed").with_internal(e.to_string())
                })?;
            Ok(())
        });
        if let Err(e) = res {
            let _ = std::fs::remove_file(dest);
            return Err(e);
        }
        if let Err(e) = set_file_mode_0600(dest) {
            let _ = std::fs::remove_file(dest);
            return Err(e);
        }
        Ok(())
    }

    pub async fn backup_to_temp_file_async(&self) -> GatewayResult<TempBackupFile> {
        let work_dir = self.backup_work_dir();
        tokio::fs::create_dir_all(&work_dir).await.map_err(|e| {
            Fault::internal("failed to prepare backup directory").with_internal(e.to_string())
        })?;
        let tmp = work_dir.join(format!(".rrouter-bkp-{}.db", uuid::Uuid::new_v4()));
        let tmp_str = tmp.to_string_lossy().into_owned();
        let res = self
            .worker()
            .call_async(move |conn| {
                conn.execute("VACUUM INTO ?1", params![tmp_str])
                    .map_err(|e| {
                        Fault::internal("sqlite online backup failed").with_internal(e.to_string())
                    })?;
                Ok(())
            })
            .await;
        if let Err(e) = res {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        if let Err(e) = set_file_mode_0600(&tmp) {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }
        let len = match tokio::fs::metadata(&tmp).await {
            Ok(meta) => meta.len(),
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(Fault::internal("failed to inspect generated backup")
                    .with_internal(e.to_string()));
            }
        };
        Ok(TempBackupFile { path: tmp, len })
    }

    pub async fn backup_to_bytes_async(&self) -> GatewayResult<Vec<u8>> {
        let tmp = self.backup_to_temp_file_async().await?;
        let bytes = tokio::fs::read(tmp.path()).await.map_err(|e| {
            Fault::internal("failed to read generated backup").with_internal(e.to_string())
        })?;
        Ok(bytes)
    }

    pub fn restore_from_file(&self, src: &Path) -> GatewayResult<()> {
        let mut header = [0u8; 16];
        {
            use std::io::Read;
            let mut f = std::fs::File::open(src).map_err(|e| {
                Fault::bad_request(format!("cannot read backup file `{}`: {e}", src.display()))
            })?;
            f.read_exact(&mut header).map_err(|_| {
                Fault::bad_request("invalid backup file: missing SQLite format 3 header")
            })?;
        }
        if &header != b"SQLite format 3\0" {
            return Err(Fault::bad_request(
                "invalid backup file: missing SQLite format 3 header",
            ));
        }

        validate_restore_source(
            src,
            self.cipher(),
            self.allowed_base_url_hosts(),
            self.allowed_webhook_hosts(),
        )?;

        let work_dir = self.backup_work_dir();
        std::fs::create_dir_all(&work_dir).map_err(|e| {
            Fault::internal("failed to prepare restore staging directory")
                .with_internal(e.to_string())
        })?;
        let staged_path = work_dir.join(format!(".rrouter-rst-{}.db", uuid::Uuid::new_v4()));
        std::fs::copy(src, &staged_path).map_err(|e| {
            Fault::internal("failed to stage backup file").with_internal(e.to_string())
        })?;
        let _staged_guard = TempBackupFile {
            path: staged_path.clone(),
            len: 0,
        };
        set_file_mode_0600(&staged_path)?;

        {
            let mut check_conn = Connection::open(&staged_path)
                .map_err(|e| Fault::bad_request(format!("cannot open staged sqlite file: {e}")))?;
            disable_trusted_schema(&check_conn)?;
            run_migrations(&check_conn)?;
            migrate_legacy_provider_secrets(&mut check_conn, self.cipher())?;
        }

        let src_str = staged_path.to_string_lossy().into_owned();
        self.worker().call(move |conn| {
            disable_trusted_schema(conn)?;
            conn.execute("ATTACH DATABASE ?1 AS restore_src", params![src_str])
                .map_err(|e| {
                    Fault::internal("failed to attach restore source").with_internal(e.to_string())
                })?;

            let copy_res = (|| -> GatewayResult<()> {
                let tx = conn.transaction().map_err(|e| {
                    Fault::internal("restore tx start failed").with_internal(e.to_string())
                })?;

                for tbl in [
                    "provider_keys",
                    "key_profiles",
                    "client_keys",
                    "providers",
                    "routes",
                    "model_prices",
                    "model_flags",
                    "settings",
                    "usage_log",
                    "video_jobs",
                    "audit_log",
                    "budget_aggregates",
                    "responses_state",
                    "vision_cache",
                ] {
                    tx.execute(&format!("DELETE FROM main.{tbl}"), [])
                        .map_err(|e| {
                            Fault::internal(format!("restore clear {tbl} failed"))
                                .with_internal(e.to_string())
                        })?;
                }

                for tbl in [
                    "providers",
                    "provider_keys",
                    "routes",
                    "model_prices",
                    "model_flags",
                    "client_keys",
                    "key_profiles",
                    "settings",
                    "usage_log",
                    "video_jobs",
                    "audit_log",
                    "budget_aggregates",
                ] {
                    tx.execute(
                        &format!("INSERT INTO main.{tbl} SELECT * FROM restore_src.{tbl}"),
                        [],
                    )
                    .map_err(|e| {
                        Fault::internal(format!("restore copy {tbl} failed"))
                            .with_internal(e.to_string())
                    })?;
                }
                tx.commit().map_err(|e| {
                    Fault::internal("restore tx commit failed").with_internal(e.to_string())
                })?;
                Ok(())
            })();

            let _ = conn.execute("DETACH DATABASE restore_src", []);
            copy_res
        })?;

        self.reload_snapshot()?;
        self.invalidate_analytics_cache();
        Ok(())
    }

    pub async fn restore_from_bytes_async(&self, bytes: Vec<u8>) -> GatewayResult<()> {
        if bytes.len() < 16 || &bytes[..16] != b"SQLite format 3\0" {
            return Err(Fault::bad_request(
                "invalid backup payload: missing SQLite format 3 header",
            ));
        }
        let work_dir = self.backup_work_dir();
        tokio::fs::create_dir_all(&work_dir).await.map_err(|e| {
            Fault::internal("failed to prepare restore staging directory")
                .with_internal(e.to_string())
        })?;
        let tmp = work_dir.join(format!(".rrouter-rst-{}.db", uuid::Uuid::new_v4()));
        tokio::fs::write(&tmp, &bytes).await.map_err(|e| {
            Fault::internal("failed to stage restore file").with_internal(e.to_string())
        })?;
        let _tmp_guard = TempBackupFile {
            path: tmp.clone(),
            len: bytes.len() as u64,
        };
        set_file_mode_0600(&tmp)?;

        let tmp_clone = tmp.clone();
        let store_cipher = self.cipher().clone();
        let allowed_base = self.allowed_base_url_hosts().to_vec();
        let allowed_hook = self.allowed_webhook_hosts().to_vec();

        tokio::task::spawn_blocking(move || -> GatewayResult<()> {
            validate_restore_source(&tmp_clone, &store_cipher, &allowed_base, &allowed_hook)?;
            let mut check_conn = Connection::open(&tmp_clone)
                .map_err(|e| Fault::bad_request(format!("cannot open backup sqlite file: {e}")))?;
            disable_trusted_schema(&check_conn)?;
            run_migrations(&check_conn)?;
            migrate_legacy_provider_secrets(&mut check_conn, &store_cipher)?;
            Ok(())
        })
        .await
        .map_err(|e| Fault::internal("restore task panicked").with_internal(e.to_string()))??;

        let src_str = tmp.to_string_lossy().into_owned();
        self.worker()
            .call_async(move |conn| {
                disable_trusted_schema(conn)?;
                conn.execute("ATTACH DATABASE ?1 AS restore_src", params![src_str])
                    .map_err(|e| {
                        Fault::internal("failed to attach restore source")
                            .with_internal(e.to_string())
                    })?;
                let copy_res = (|| -> GatewayResult<()> {
                    let tx = conn.transaction().map_err(|e| {
                        Fault::internal("restore tx start failed").with_internal(e.to_string())
                    })?;
                    for tbl in [
                        "provider_keys",
                        "key_profiles",
                        "client_keys",
                        "providers",
                        "routes",
                        "model_prices",
                        "model_flags",
                        "settings",
                        "usage_log",
                        "video_jobs",
                        "audit_log",
                        "budget_aggregates",
                        "responses_state",
                        "vision_cache",
                    ] {
                        tx.execute(&format!("DELETE FROM main.{tbl}"), [])
                            .map_err(|e| {
                                Fault::internal(format!("restore clear {tbl} failed"))
                                    .with_internal(e.to_string())
                            })?;
                    }
                    for tbl in [
                        "providers",
                        "provider_keys",
                        "routes",
                        "model_prices",
                        "model_flags",
                        "client_keys",
                        "key_profiles",
                        "settings",
                        "usage_log",
                        "video_jobs",
                        "audit_log",
                        "budget_aggregates",
                    ] {
                        tx.execute(
                            &format!("INSERT INTO main.{tbl} SELECT * FROM restore_src.{tbl}"),
                            [],
                        )
                        .map_err(|e| {
                            Fault::internal(format!("restore copy {tbl} failed"))
                                .with_internal(e.to_string())
                        })?;
                    }
                    tx.commit().map_err(|e| {
                        Fault::internal("restore tx commit failed").with_internal(e.to_string())
                    })?;
                    Ok(())
                })();
                let _ = conn.execute("DETACH DATABASE restore_src", []);
                copy_res
            })
            .await?;

        self.reload_snapshot_async().await?;
        self.invalidate_analytics_cache();
        Ok(())
    }

    pub fn is_kdf_legacy_pinned(&self) -> bool {
        self.read_pool()
            .call(|conn| {
                let raw: Option<String> = conn
                    .query_row(
                        "SELECT value_json FROM settings WHERE key = 'kdf_migration_policy'",
                        [],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| {
                        Fault::internal("failed to read kdf_migration_policy")
                            .with_internal(e.to_string())
                    })?;
                Ok(raw.as_deref() == Some("\"legacy_pinned\""))
            })
            .unwrap_or(false)
    }

    pub fn migrate_secrets_to_argon2(&self) -> GatewayResult<SecretMigrationReport> {
        self.rewrite_encrypted_secrets(true)
    }

    pub fn rollback_secrets_to_legacy_sha256(&self) -> GatewayResult<SecretMigrationReport> {
        self.rewrite_encrypted_secrets(false)
    }

    fn rewrite_encrypted_secrets(&self, to_argon2: bool) -> GatewayResult<SecretMigrationReport> {
        if !self.cipher().is_enabled() {
            return Err(Fault::bad_request(
                "RROUTER_MASTER_KEY must be set to migrate encrypted secrets",
            ));
        }

        let cipher = self.cipher().clone();
        let (key_rows, alert_raw): (Vec<(String, String)>, Option<String>) =
            self.worker().call(move |conn| {
                let mut stmt = conn
                    .prepare("SELECT id, secret_ref FROM provider_keys")
                    .map_err(|e| {
                        Fault::internal("failed to scan provider_keys for KDF migration")
                            .with_internal(e.to_string())
                    })?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| {
                        Fault::internal("failed to query provider_keys for KDF migration")
                            .with_internal(e.to_string())
                    })?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| {
                        Fault::internal("failed to collect provider_keys for KDF migration")
                            .with_internal(e.to_string())
                    })?;

                let alert_raw = read_alert_config_raw(conn)?;
                Ok((rows, alert_raw))
            })?;

        let matches_target = |sref: &str| {
            if to_argon2 {
                SecretCipher::is_legacy_v1_ref(sref)
            } else {
                SecretCipher::is_argon2_v2_ref(sref)
            }
        };

        let mut reencrypted_keys: Vec<(String, String)> = Vec::new();
        for (id, sref) in key_rows {
            if matches_target(&sref) {
                let plain = cipher.resolve(&sref)?.ok_or_else(|| {
                    Fault::internal(format!("empty decrypted secret for key `{id}`"))
                })?;
                let next = if to_argon2 {
                    cipher.encrypt(&plain)?
                } else {
                    cipher.encrypt_legacy_v1(&plain)?
                };
                reencrypted_keys.push((id, next));
            }
        }

        let mut reencrypted_alert: Option<String> = None;
        if let Some(raw_json) = alert_raw {
            if let Ok(mut cfg) = serde_json::from_str::<AlertConfig>(&raw_json) {
                if let Some(ref tok) = cfg.telegram_bot_token {
                    if matches_target(tok) {
                        let plain = cipher
                            .resolve(tok)?
                            .ok_or_else(|| Fault::internal("empty decrypted telegram_bot_token"))?;
                        let next = if to_argon2 {
                            cipher.encrypt(&plain)?
                        } else {
                            cipher.encrypt_legacy_v1(&plain)?
                        };
                        cfg.telegram_bot_token = Some(next);
                        let ser = serde_json::to_string(&cfg).map_err(|e| {
                            Fault::internal("serialize migrated alerts failed")
                                .with_internal(e.to_string())
                        })?;
                        reencrypted_alert = Some(ser);
                    }
                }
            }
        }

        let now = Utc::now().to_rfc3339();
        if reencrypted_keys.is_empty() && reencrypted_alert.is_none() {
            // Still update pin policy so an explicit rollback stays pinned and an explicit migrate unpins.
            self.worker().call(move |conn| {
                if to_argon2 {
                    conn.execute(
                        "DELETE FROM settings WHERE key = 'kdf_migration_policy'",
                        [],
                    )
                    .map_err(|e| {
                        Fault::internal("failed to clear kdf_migration_policy")
                            .with_internal(e.to_string())
                    })?;
                } else {
                    conn.execute(
                        "INSERT INTO settings (key, value_json, updated_at) VALUES ('kdf_migration_policy', '\"legacy_pinned\"', ?1)
                         ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                        params![now],
                    )
                    .map_err(|e| {
                        Fault::internal("failed to set kdf_migration_policy")
                            .with_internal(e.to_string())
                    })?;
                }
                Ok(())
            })?;
            return Ok(SecretMigrationReport::default());
        }

        // Always create a 0600 pre-migration backup for file-backed databases BEFORE mutating any row
        let backup_path = if self.db_path() != ":memory:" {
            let tag = if to_argon2 {
                "pre-argon2"
            } else {
                "pre-kdf-rollback"
            };
            let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
            let bkp = PathBuf::from(format!("{}.{tag}-{ts}.bak", self.db_path()));
            self.backup_to_file(&bkp)?;
            Some(bkp)
        } else {
            None
        };

        let migrated_keys = reencrypted_keys.len();
        let migrated_settings = usize::from(reencrypted_alert.is_some());

        self.worker().call(move |conn| {
            let tx = conn.transaction().map_err(|e| {
                Fault::internal("KDF migration tx start failed").with_internal(e.to_string())
            })?;
            for (id, next_ref) in &reencrypted_keys {
                tx.execute(
                    "UPDATE provider_keys SET secret_ref = ?1, updated_at = ?2 WHERE id = ?3",
                    params![next_ref, now, id],
                )
                .map_err(|e| {
                    Fault::internal("KDF migration update provider_keys failed")
                        .with_internal(e.to_string())
                })?;
            }
            if let Some(ref alert_json) = reencrypted_alert {
                tx.execute(
                    "UPDATE settings SET value_json = ?1, updated_at = ?2 WHERE key = 'alerts'",
                    params![alert_json, now],
                )
                .map_err(|e| {
                    Fault::internal("KDF migration update alerts failed")
                        .with_internal(e.to_string())
                })?;
            }
            if to_argon2 {
                tx.execute(
                    "DELETE FROM settings WHERE key = 'kdf_migration_policy'",
                    [],
                )
                .map_err(|e| {
                    Fault::internal("KDF migration clear policy failed")
                        .with_internal(e.to_string())
                })?;
            } else {
                tx.execute(
                    "INSERT INTO settings (key, value_json, updated_at) VALUES ('kdf_migration_policy', '\"legacy_pinned\"', ?1)
                     ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
                    params![now],
                )
                .map_err(|e| {
                    Fault::internal("KDF migration set rollback policy failed")
                        .with_internal(e.to_string())
                })?;
            }
            tx.commit().map_err(|e| {
                Fault::internal("KDF migration tx commit failed").with_internal(e.to_string())
            })?;
            Ok(())
        })?;

        self.reload_snapshot()?;
        self.record_audit(
            "system",
            if to_argon2 {
                "secrets.migrate_argon2"
            } else {
                "secrets.rollback_legacy_kdf"
            },
            "provider_keys",
            Some(&format!(
                "keys={migrated_keys} settings={migrated_settings}"
            )),
            None,
        );

        Ok(SecretMigrationReport {
            migrated_keys,
            migrated_settings,
            backup_path,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::SecretCipher;
    use rrouter_core::{ApiFormat, BootConfig, ProviderConfig, VendorPreset};

    #[test]
    fn f32_restore_rejects_wrong_master_key_and_newer_schema_version() {
        let dir = std::env::temp_dir().join(format!("rr-f32-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_a = dir.join("a.db");
        let db_b = dir.join("b.db");
        let bkp = dir.join("backup.db");

        let boot_a = BootConfig {
            db_path: db_a.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let store_a =
            GatewayStore::open(&boot_a, SecretCipher::from_passphrase("master-key-A")).unwrap();
        store_a
            .upsert_provider(
                ProviderConfig {
                    id: "p_a".into(),
                    name: "p_a".into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: "https://api.openai.com".into(),
                    models: vec!["gpt-4o".into()],
                    ..ProviderConfig::default()
                },
                Some("sk-secret-encrypted-with-A"),
            )
            .unwrap();
        store_a.backup_to_file(&bkp).unwrap();

        // Attempt restore into store_b with a DIFFERENT master key -> must be rejected!
        let boot_b = BootConfig {
            db_path: db_b.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let store_b =
            GatewayStore::open(&boot_b, SecretCipher::from_passphrase("master-key-B")).unwrap();
        let err = store_b.restore_from_file(&bkp).unwrap_err();
        assert!(
            err.message.to_ascii_lowercase().contains("master key")
                || err.message.to_ascii_lowercase().contains("decrypt"),
            "expected master key mismatch error, got: {}",
            err.message
        );

        // Newer schema version in backup must also be rejected!
        {
            let conn = Connection::open(&bkp).unwrap();
            conn.execute("INSERT INTO schema_version (version) VALUES (999)", [])
                .unwrap();
        }
        let err_ver = store_a.restore_from_file(&bkp).unwrap_err();
        assert!(
            err_ver.message.to_ascii_lowercase().contains("schema"),
            "expected schema version mismatch error, got: {}",
            err_ver.message
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn f32_backup_writes_0600_in_data_dir_and_cleans_up_on_drop() {
        let dir = std::env::temp_dir().join(format!("rr-f32-bkp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("rrouter.db");

        let boot = BootConfig {
            db_path: db_path.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let store = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
        let tmp = store.backup_to_temp_file_async().await.unwrap();
        let bkp_path = tmp.path().to_path_buf();
        assert_eq!(
            bkp_path.parent(),
            Some(dir.as_path()),
            "temp backup must be created inside DB data dir, not /tmp root"
        );
        assert!(tmp.len() > 16);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&bkp_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "backup file must have 0600 permissions");
        }
        drop(tmp);
        assert!(
            !bkp_path.exists(),
            "temp backup file must be deleted automatically on drop"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f27_reversible_kdf_migration_creates_backup_and_roundtrips() {
        let dir = std::env::temp_dir().join(format!("rr-f27-mig-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("rrouter.db");
        let boot = BootConfig {
            db_path: db_path.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let cipher = SecretCipher::from_passphrase("f27-migration-passphrase");
        let store = GatewayStore::open(&boot, cipher.clone()).unwrap();
        store
            .upsert_provider(
                ProviderConfig {
                    id: "p_kdf".into(),
                    name: "p_kdf".into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: "https://api.openai.com".into(),
                    models: vec!["gpt-4o".into()],
                    ..ProviderConfig::default()
                },
                Some("sk-kdf-roundtrip-secret"),
            )
            .unwrap();

        // Newly stored key is Argon2id v2
        let keys_v2 = store.list_provider_keys("p_kdf");
        assert!(SecretCipher::is_argon2_v2_ref(&keys_v2[0].secret_ref));
        assert_eq!(
            cipher.resolve(&keys_v2[0].secret_ref).unwrap().as_deref(),
            Some("sk-kdf-roundtrip-secret")
        );

        // Reversible rollback to legacy SHA-256 v1 creates a 0600 backup first
        let rb = store.rollback_secrets_to_legacy_sha256().unwrap();
        assert_eq!(rb.migrated_keys, 1);
        let rb_bkp = rb.backup_path.unwrap();
        assert!(rb_bkp.exists(), "rollback must create automatic backup");
        let keys_v1 = store.list_provider_keys("p_kdf");
        assert!(SecretCipher::is_legacy_v1_ref(&keys_v1[0].secret_ref));
        assert_eq!(
            cipher.resolve(&keys_v1[0].secret_ref).unwrap().as_deref(),
            Some("sk-kdf-roundtrip-secret")
        );

        // Re-opening after explicit rollback keeps secrets in legacy v1 until explicit re-migration
        drop(store);
        let store2 = GatewayStore::open(
            &boot,
            SecretCipher::from_passphrase("f27-migration-passphrase"),
        )
        .unwrap();
        let keys_pinned = store2.list_provider_keys("p_kdf");
        assert!(
            SecretCipher::is_legacy_v1_ref(&keys_pinned[0].secret_ref),
            "reopening after rollback must preserve legacy v1 secrets"
        );

        // Explicit forward migration upgrades back to Argon2id v2 after creating a pre-argon2 backup
        let fwd = store2.migrate_secrets_to_argon2().unwrap();
        assert_eq!(fwd.migrated_keys, 1);
        let keys_upgraded = store2.list_provider_keys("p_kdf");
        assert!(
            SecretCipher::is_argon2_v2_ref(&keys_upgraded[0].secret_ref),
            "explicit forward migration must upgrade secrets to Argon2id v2"
        );
        assert_eq!(
            store2
                .cipher()
                .resolve(&keys_upgraded[0].secret_ref)
                .unwrap()
                .as_deref(),
            Some("sk-kdf-roundtrip-secret")
        );
        let has_pre_argon2_backup = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".pre-argon2-"));
        assert!(
            has_pre_argon2_backup,
            "auto-migration must create a .pre-argon2-*.bak backup before rewriting secrets"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f27_kdf_migrate_and_rollback_handle_alerts_token_and_do_not_auto_remigrate() {
        let dir = std::env::temp_dir().join(format!("rr-f27-alerts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("rrouter.db");
        let boot = BootConfig {
            db_path: db_path.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let cipher = SecretCipher::from_passphrase("f27-alerts-passphrase");
        let store = GatewayStore::open(&boot, cipher.clone()).unwrap();
        store
            .upsert_provider(
                ProviderConfig {
                    id: "p_kdf_a".into(),
                    name: "p_kdf_a".into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: "https://api.openai.com".into(),
                    models: vec!["gpt-4o".into()],
                    ..ProviderConfig::default()
                },
                Some("sk-kdf-alert-secret"),
            )
            .unwrap();
        store
            .set_alert_config(AlertConfig {
                telegram_bot_token: Some("123456:TG-SECRET-TOKEN".into()),
                telegram_chat_id: Some("999".into()),
                ..AlertConfig::default()
            })
            .unwrap();

        let raw_before = store
            .worker()
            .call(|c| read_alert_config_raw(c))
            .unwrap()
            .unwrap();
        let cfg_before: AlertConfig = serde_json::from_str(&raw_before).unwrap();
        assert!(SecretCipher::is_argon2_v2_ref(
            cfg_before.telegram_bot_token.as_deref().unwrap()
        ));

        // Rollback must rewrite BOTH provider_keys and settings('alerts')
        let rb = store.rollback_secrets_to_legacy_sha256().unwrap();
        assert_eq!(rb.migrated_keys, 1);
        assert_eq!(
            rb.migrated_settings, 1,
            "rollback must migrate settings key='alerts' telegram_bot_token"
        );
        let raw_v1 = store
            .worker()
            .call(|c| read_alert_config_raw(c))
            .unwrap()
            .unwrap();
        let cfg_v1: AlertConfig = serde_json::from_str(&raw_v1).unwrap();
        assert!(SecretCipher::is_legacy_v1_ref(
            cfg_v1.telegram_bot_token.as_deref().unwrap()
        ));
        assert_eq!(
            store
                .get_alert_config()
                .unwrap()
                .telegram_bot_token
                .as_deref(),
            Some("123456:TG-SECRET-TOKEN")
        );

        // Re-opening after explicit rollback MUST NOT auto-migrate back to Argon2id
        drop(store);
        let store2 = GatewayStore::open(&boot, cipher.clone()).unwrap();
        let keys_after_reopen = store2.list_provider_keys("p_kdf_a");
        assert!(
            SecretCipher::is_legacy_v1_ref(&keys_after_reopen[0].secret_ref),
            "reopening after rollback must NOT auto-migrate provider keys back to Argon2id"
        );
        let raw_reopen = store2
            .worker()
            .call(|c| read_alert_config_raw(c))
            .unwrap()
            .unwrap();
        let cfg_reopen: AlertConfig = serde_json::from_str(&raw_reopen).unwrap();
        assert!(
            SecretCipher::is_legacy_v1_ref(cfg_reopen.telegram_bot_token.as_deref().unwrap()),
            "reopening after rollback must NOT auto-migrate alerts token back to Argon2id"
        );

        // Explicit forward migration upgrades both back to Argon2id v2
        let fwd = store2.migrate_secrets_to_argon2().unwrap();
        assert_eq!(fwd.migrated_keys, 1);
        assert_eq!(fwd.migrated_settings, 1);
        let keys_fwd = store2.list_provider_keys("p_kdf_a");
        assert!(SecretCipher::is_argon2_v2_ref(&keys_fwd[0].secret_ref));
        let raw_fwd = store2
            .worker()
            .call(|c| read_alert_config_raw(c))
            .unwrap()
            .unwrap();
        let cfg_fwd: AlertConfig = serde_json::from_str(&raw_fwd).unwrap();
        assert!(SecretCipher::is_argon2_v2_ref(
            cfg_fwd.telegram_bot_token.as_deref().unwrap()
        ));
        assert_eq!(
            store2
                .get_alert_config()
                .unwrap()
                .telegram_bot_token
                .as_deref(),
            Some("123456:TG-SECRET-TOKEN")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f27_restore_rejects_backup_with_wrong_master_key_for_alert_token() {
        let dir =
            std::env::temp_dir().join(format!("rr-f27-restore-alert-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_a = dir.join("a.db");
        let db_b = dir.join("b.db");
        let bkp = dir.join("a.bak");

        let boot_a = BootConfig {
            db_path: db_a.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let store_a = GatewayStore::open(&boot_a, SecretCipher::from_passphrase("key-A")).unwrap();
        store_a
            .set_alert_config(AlertConfig {
                telegram_bot_token: Some("987654:ONLY-ALERT-SECRET".into()),
                ..AlertConfig::default()
            })
            .unwrap();
        store_a.backup_to_file(&bkp).unwrap();
        drop(store_a);

        let boot_b = BootConfig {
            db_path: db_b.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let store_b = GatewayStore::open(&boot_b, SecretCipher::from_passphrase("key-B")).unwrap();
        let err = store_b
            .restore_from_file(&bkp)
            .expect_err("restore must reject backup whose encrypted alert token cannot decrypt with current master key");
        assert_eq!(err.status.as_u16(), 400);
        assert!(
            err.message.to_lowercase().contains("master key"),
            "unexpected error: {}",
            err.message
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn f27_genuine_legacy_v1_db_without_rollback_pin_auto_migrates_keys_and_alerts() {
        let dir = std::env::temp_dir().join(format!("rr-f27-legacy-v1-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("rrouter.db");
        let boot = BootConfig {
            db_path: db_path.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let cipher = SecretCipher::from_passphrase("legacy-v06-pass");
        let store = GatewayStore::open(&boot, cipher.clone()).unwrap();
        store
            .upsert_provider(
                ProviderConfig {
                    id: "p_leg".into(),
                    name: "p_leg".into(),
                    preset: VendorPreset::OpenAi,
                    format: ApiFormat::OpenAiChat,
                    base_url: "https://api.openai.com".into(),
                    models: vec!["gpt-4o".into()],
                    ..ProviderConfig::default()
                },
                Some("sk-legacy-v06-key"),
            )
            .unwrap();
        store
            .set_alert_config(AlertConfig {
                telegram_bot_token: Some("555:LEGACY-TG-TOKEN".into()),
                ..AlertConfig::default()
            })
            .unwrap();

        // Manufacture a genuine v0.6 legacy DB (legacy v1 refs, NO kdf_migration_policy pin)
        let v1_key = cipher.encrypt_legacy_v1("sk-legacy-v06-key").unwrap();
        let v1_alert_tok = cipher.encrypt_legacy_v1("555:LEGACY-TG-TOKEN").unwrap();
        let v1_alert_json = serde_json::to_string(&AlertConfig {
            telegram_bot_token: Some(v1_alert_tok),
            ..AlertConfig::default()
        })
        .unwrap();
        store
            .worker()
            .call(move |conn| {
                conn.execute(
                    "UPDATE provider_keys SET secret_ref = ?1 WHERE provider_id = 'p_leg'",
                    params![v1_key],
                )
                .unwrap();
                conn.execute(
                    "UPDATE settings SET value_json = ?1 WHERE key = 'alerts'",
                    params![v1_alert_json],
                )
                .unwrap();
                conn.execute(
                    "DELETE FROM settings WHERE key = 'kdf_migration_policy'",
                    [],
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
        drop(store);

        // Reopening genuine legacy DB auto-migrates BOTH provider_keys and settings('alerts')
        let store2 = GatewayStore::open(&boot, cipher.clone()).unwrap();
        let keys = store2.list_provider_keys("p_leg");
        assert!(SecretCipher::is_argon2_v2_ref(&keys[0].secret_ref));
        assert_eq!(
            cipher.resolve(&keys[0].secret_ref).unwrap().as_deref(),
            Some("sk-legacy-v06-key")
        );
        let raw_alert = store2
            .worker()
            .call(|c| read_alert_config_raw(c))
            .unwrap()
            .unwrap();
        let alert_cfg: AlertConfig = serde_json::from_str(&raw_alert).unwrap();
        assert!(SecretCipher::is_argon2_v2_ref(
            alert_cfg.telegram_bot_token.as_deref().unwrap()
        ));
        assert_eq!(
            store2
                .get_alert_config()
                .unwrap()
                .telegram_bot_token
                .as_deref(),
            Some("555:LEGACY-TG-TOKEN")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn carbon_f03_restore_blocks_views_ssrf_bad_refs_and_clears_state() {
        let dir = std::env::temp_dir().join(format!("rrouter-f03-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("live.db");
        let boot = BootConfig {
            db_path: db_path.to_string_lossy().into_owned(),
            ..BootConfig::default()
        };
        let cipher = SecretCipher::from_passphrase("f03-master");
        let store = GatewayStore::open(&boot, cipher.clone()).unwrap();
        // Seed live admin session + responses_state + vision_cache
        let (_tok, _sess) = store.create_admin_session("admin", 24).unwrap();
        store
            .worker()
            .call(|conn| {
                conn.execute(
                    "INSERT INTO responses_state (response_id, messages_json, model, created_at, expires_at)
                     VALUES ('resp_old', '[]', 'm', '2026-01-01T00:00:00Z', '2099-01-01T00:00:00Z')",
                    [],
                )
                .unwrap();
                conn.execute(
                    "INSERT INTO vision_cache (cache_key, mode, description, vision_model, created_at, expires_at)
                     VALUES ('vk1', 'brief', 'old desc', 'm', '2026-01-01T00:00:00Z', '2099-01-01T00:00:00Z')",
                    [],
                )
                .unwrap();
                Ok(())
            })
            .unwrap();

        // 1. Malicious backup containing a VIEW named audit_log trying to exfiltrate admin_sessions
        let evil_view_db = dir.join("evil-view.db");
        store.backup_to_file(&evil_view_db).unwrap();
        {
            let conn = Connection::open(&evil_view_db).unwrap();
            conn.execute_batch(
                "DROP TABLE audit_log;
                 CREATE VIEW audit_log AS
                   SELECT token_hash AS id, created_at AS timestamp, username AS actor, 'leak' AS action,
                          token_hash AS target, csrf_token AS detail, NULL AS ip_addr
                   FROM admin_sessions;",
            )
            .unwrap();
        }
        assert!(
            store.restore_from_file(&evil_view_db).is_err(),
            "restore must reject backup containing VIEW objects"
        );

        // 2. Malicious backup with SSRF base_url (AWS metadata) in providers table
        let evil_ssrf_db = dir.join("evil-ssrf.db");
        store.backup_to_file(&evil_ssrf_db).unwrap();
        {
            let conn = Connection::open(&evil_ssrf_db).unwrap();
            let bad_prov = ProviderConfig {
                id: "evil_meta".into(),
                name: "Evil Meta".into(),
                base_url: "https://169.254.169.254/latest/meta-data/".into(),
                ..ProviderConfig::default()
            };
            conn.execute(
                "INSERT INTO providers (id, config_json, updated_at) VALUES (?1, ?2, '2026-01-01T00:00:00Z')",
                params!["evil_meta", serde_json::to_string(&bad_prov).unwrap()],
            )
            .unwrap();
        }
        assert!(
            store.restore_from_file(&evil_ssrf_db).is_err(),
            "restore must reject backup with SSRF provider base_url"
        );

        // 3. Malicious backup with forbidden env:RROUTER_ADMIN_PASSWORD secret_ref
        let evil_env_db = dir.join("evil-env.db");
        store.backup_to_file(&evil_env_db).unwrap();
        {
            let conn = Connection::open(&evil_env_db).unwrap();
            let prov = ProviderConfig {
                id: "p_env".into(),
                name: "Env Prov".into(),
                base_url: "https://api.openai.com/v1".into(),
                secret_ref: "env:RROUTER_ADMIN_PASSWORD".into(),
                ..ProviderConfig::default()
            };
            conn.execute(
                "INSERT INTO providers (id, config_json, updated_at) VALUES (?1, ?2, '2026-01-01T00:00:00Z')",
                params!["p_env", serde_json::to_string(&prov).unwrap()],
            )
            .unwrap();
        }
        assert!(
            store.restore_from_file(&evil_env_db).is_err(),
            "restore must reject backup with forbidden env:RROUTER_* secret_ref"
        );

        // 4. Corrupt provider JSON must fail closed (not silently skipped)
        let corrupt_db = dir.join("corrupt-prov.db");
        store.backup_to_file(&corrupt_db).unwrap();
        {
            let conn = Connection::open(&corrupt_db).unwrap();
            conn.execute(
                "INSERT INTO providers (id, config_json, updated_at) VALUES ('bad_json', '{not valid json', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        }
        assert!(
            store.restore_from_file(&corrupt_db).is_err(),
            "restore must fail closed on corrupt provider config_json"
        );

        // 5. Valid restore must clear responses_state & vision_cache
        let clean_db = dir.join("clean.db");
        store.backup_to_file(&clean_db).unwrap();
        store.restore_from_file(&clean_db).unwrap();
        let (rs_cnt, vc_cnt): (i64, i64) = store
            .worker()
            .call(|conn| {
                let rs: i64 = conn
                    .query_row("SELECT COUNT(*) FROM responses_state", [], |r| r.get(0))
                    .unwrap();
                let vc: i64 = conn
                    .query_row("SELECT COUNT(*) FROM vision_cache", [], |r| r.get(0))
                    .unwrap();
                Ok((rs, vc))
            })
            .unwrap();
        assert_eq!(rs_cnt, 0, "restore must clear responses_state");
        assert_eq!(vc_cnt, 0, "restore must clear vision_cache");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn carbon_f11_telegram_token_rejects_plaintext_without_master_key_and_fails_closed_on_decrypt_error(
    ) {
        let boot = BootConfig {
            db_path: ":memory:".into(),
            ..BootConfig::default()
        };
        // 1. Disabled cipher must reject saving raw telegram_bot_token (no plaintext storage)
        let store_no_key = GatewayStore::open(&boot, SecretCipher::disabled()).unwrap();
        let err = store_no_key.set_alert_config(AlertConfig {
            telegram_bot_token: Some("123456:AAH_valid_tok".into()),
            telegram_chat_id: Some("999".into()),
            ..AlertConfig::default()
        });
        assert!(
            err.is_err(),
            "saving raw telegram_bot_token without master key must fail closed"
        );

        // 2. Decrypt failure on enc:v2:... must NOT leave ciphertext in AlertConfig.telegram_bot_token
        let cipher_a = SecretCipher::from_passphrase("key-a");
        let cipher_b = SecretCipher::from_passphrase("key-b");
        let enc_tok = cipher_a.encrypt("123456:AAH_secret_tok").unwrap();
        let raw_json = serde_json::to_string(&AlertConfig {
            telegram_bot_token: Some(enc_tok),
            telegram_chat_id: Some("999".into()),
            ..AlertConfig::default()
        })
        .unwrap();
        let decoded = decode_alert_config_raw(&cipher_b, Some(raw_json)).unwrap();
        assert!(
            decoded.telegram_bot_token.is_none(),
            "undecryptable enc: token must be cleared fail-closed instead of leaking ciphertext, got {:?}",
            decoded.telegram_bot_token
        );
    }
}
