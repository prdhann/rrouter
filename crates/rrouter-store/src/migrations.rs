use rrouter_core::{Fault, GatewayResult};
use rusqlite::Connection;

pub const CURRENT_SCHEMA_VERSION: i64 = 6;

const SCHEMA_V1_PRAGMAS: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;
"#;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS schema_version (
    version INTEGER PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS providers (
    id TEXT PRIMARY KEY,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS routes (
    name TEXT PRIMARY KEY,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS model_prices (
    key TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS model_flags (
    key TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS client_keys (
    id TEXT PRIMARY KEY,
    key_prefix TEXT NOT NULL,
    key_hash TEXT NOT NULL UNIQUE,
    active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    revoked_at TEXT
);

CREATE TABLE IF NOT EXISTS key_profiles (
    key_id TEXT PRIMARY KEY REFERENCES client_keys(id) ON DELETE CASCADE,
    profile_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS usage_log (
    id TEXT PRIMARY KEY,
    timestamp TEXT NOT NULL,
    key_id TEXT,
    key_name TEXT NOT NULL,
    client_format TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    route TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model TEXT NOT NULL,
    status_code INTEGER NOT NULL,
    outcome TEXT NOT NULL,
    attempts INTEGER NOT NULL,
    latency_ms INTEGER NOT NULL,
    ttfb_ms INTEGER,
    input_tokens INTEGER,
    output_tokens INTEGER,
    cached_input_tokens INTEGER,
    reasoning_tokens INTEGER,
    estimated_cost_usd REAL,
    vision_adapter_used INTEGER NOT NULL DEFAULT 0,
    session_id TEXT,
    error_code TEXT
);

CREATE INDEX IF NOT EXISTS idx_usage_log_ts ON usage_log(timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_usage_log_key ON usage_log(key_name, timestamp DESC);
CREATE INDEX IF NOT EXISTS idx_usage_log_session ON usage_log(session_id, timestamp DESC);

CREATE TABLE IF NOT EXISTS vision_cache (
    cache_key TEXT PRIMARY KEY,
    mode TEXT NOT NULL,
    description TEXT NOT NULL,
    vision_model TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_vision_cache_expires ON vision_cache(expires_at);

CREATE TABLE IF NOT EXISTS responses_state (
    response_id TEXT PRIMARY KEY,
    messages_json TEXT NOT NULL,
    model TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_responses_state_expires ON responses_state(expires_at);

CREATE TABLE IF NOT EXISTS video_jobs (
    id TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL,
    upstream_job_id TEXT NOT NULL,
    model TEXT NOT NULL,
    status TEXT NOT NULL,
    key_name TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    metadata_json TEXT
);

CREATE TABLE IF NOT EXISTS admin_sessions (
    token_hash TEXT PRIMARY KEY,
    csrf_token TEXT NOT NULL,
    username TEXT NOT NULL,
    created_at TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE IF NOT EXISTS provider_keys (
    id TEXT PRIMARY KEY,
    provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
    label TEXT NOT NULL,
    secret_ref TEXT NOT NULL,
    secret_hash TEXT NOT NULL,
    last4 TEXT NOT NULL,
    priority INTEGER NOT NULL DEFAULT 0,
    weight INTEGER NOT NULL DEFAULT 1,
    rpm_limit INTEGER NOT NULL DEFAULT 0,
    tpm_limit INTEGER NOT NULL DEFAULT 0,
    quota_limit_usd REAL,
    status TEXT NOT NULL DEFAULT 'active',
    disable_reason TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider_id, secret_hash)
);

CREATE INDEX IF NOT EXISTS idx_provider_keys_provider
    ON provider_keys(provider_id, priority ASC, created_at ASC);
"#;

const SCHEMA_V4: &str = r#"
CREATE TABLE IF NOT EXISTS audit_log (
    id TEXT PRIMARY KEY,
    timestamp TEXT NOT NULL,
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    detail TEXT,
    ip_addr TEXT
);
CREATE INDEX IF NOT EXISTS idx_audit_log_ts ON audit_log(timestamp DESC);
"#;

const SCHEMA_V5: &str = r#"
ALTER TABLE usage_log ADD COLUMN cache_write_input_tokens INTEGER;
"#;

const SCHEMA_V6_BUDGET_AGGREGATES: &str = r#"
CREATE TABLE IF NOT EXISTS budget_aggregates (
    period_kind TEXT NOT NULL,
    period_key TEXT NOT NULL,
    key_id TEXT NOT NULL,
    tokens INTEGER NOT NULL DEFAULT 0,
    cost_usd REAL NOT NULL DEFAULT 0.0,
    PRIMARY KEY (period_kind, period_key, key_id)
);
"#;

fn has_column(conn: &Connection, table: &str, col: &str) -> bool {
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    let mut found = false;
    for name in rows.flatten() {
        if name == col {
            found = true;
            break;
        }
    }
    found
}

fn run_version_tx<F>(conn: &Connection, version: i64, apply: F) -> GatewayResult<()>
where
    F: FnOnce(&Connection) -> GatewayResult<()>,
{
    conn.execute_batch("BEGIN IMMEDIATE").map_err(|e| {
        Fault::internal(format!("database migration v{version} tx start failed"))
            .with_internal(e.to_string())
    })?;
    let res = (|| -> GatewayResult<()> {
        apply(conn)?;
        conn.execute(
            "INSERT OR IGNORE INTO schema_version (version) VALUES (?1)",
            [version],
        )
        .map_err(|e| {
            Fault::internal(format!("failed to record schema version {version}"))
                .with_internal(e.to_string())
        })?;
        Ok(())
    })();
    match res {
        Ok(()) => {
            conn.execute_batch("COMMIT").map_err(|e| {
                Fault::internal(format!("database migration v{version} tx commit failed"))
                    .with_internal(e.to_string())
            })?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(err)
        }
    }
}

pub fn run_migrations(conn: &Connection) -> GatewayResult<()> {
    conn.execute_batch(SCHEMA_V1_PRAGMAS).map_err(|e| {
        Fault::internal("database pragma setup failed").with_internal(e.to_string())
    })?;
    run_version_tx(conn, 1, |c| {
        c.execute_batch(SCHEMA_V1).map_err(|e| {
            Fault::internal("database migration v1 failed").with_internal(e.to_string())
        })
    })?;

    let current_version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )
        .map_err(|e| {
            Fault::internal("failed to read schema_version").with_internal(e.to_string())
        })?;

    if current_version < 2 {
        run_version_tx(conn, 2, |c| {
            c.execute_batch(SCHEMA_V2).map_err(|e| {
                Fault::internal("database migration v2 failed").with_internal(e.to_string())
            })
        })?;
    }

    if current_version < 3 {
        run_version_tx(conn, 3, |c| {
            if !has_column(c, "usage_log", "provider_key_id") {
                c.execute_batch("ALTER TABLE usage_log ADD COLUMN provider_key_id TEXT;")
                    .map_err(|e| {
                        Fault::internal("database migration v3 failed").with_internal(e.to_string())
                    })?;
            }
            c.execute_batch(
                "CREATE INDEX IF NOT EXISTS idx_usage_log_provider_key
                 ON usage_log(provider_key_id, timestamp DESC);",
            )
            .map_err(|e| {
                Fault::internal("database migration v3 index failed").with_internal(e.to_string())
            })
        })?;
    }

    if current_version < 4 {
        run_version_tx(conn, 4, |c| {
            c.execute_batch(SCHEMA_V4).map_err(|e| {
                Fault::internal("database migration v4 failed").with_internal(e.to_string())
            })
        })?;
    }

    if current_version < 5 {
        run_version_tx(conn, 5, |c| {
            if !has_column(c, "usage_log", "cache_write_input_tokens") {
                c.execute_batch(SCHEMA_V5).map_err(|e| {
                    Fault::internal("database migration v5 failed").with_internal(e.to_string())
                })?;
            }
            Ok(())
        })?;
    }

    if current_version < 6 {
        run_version_tx(conn, 6, |c| {
            if !has_column(c, "provider_keys", "spent_usd") {
                c.execute_batch(
                    "ALTER TABLE provider_keys ADD COLUMN spent_usd REAL NOT NULL DEFAULT 0.0;",
                )
                .map_err(|e| {
                    Fault::internal("database migration v6 provider_keys failed")
                        .with_internal(e.to_string())
                })?;
            }
            c.execute_batch(SCHEMA_V6_BUDGET_AGGREGATES).map_err(|e| {
                Fault::internal("database migration v6 budget_aggregates failed")
                    .with_internal(e.to_string())
            })?;
            // Backfill lifetime provider key spend & daily/monthly client aggregates from existing usage_log
            c.execute_batch(
                "UPDATE provider_keys
                 SET spent_usd = COALESCE((
                     SELECT SUM(COALESCE(estimated_cost_usd, 0.0))
                     FROM usage_log
                     WHERE usage_log.provider_key_id = provider_keys.id
                 ), 0.0);
                 INSERT OR REPLACE INTO budget_aggregates (period_kind, period_key, key_id, tokens, cost_usd)
                 SELECT 'day', substr(timestamp, 1, 10), key_id,
                        COALESCE(SUM(COALESCE(input_tokens, 0) + COALESCE(output_tokens, 0)), 0),
                        COALESCE(SUM(COALESCE(estimated_cost_usd, 0.0)), 0.0)
                 FROM usage_log
                 WHERE key_id IS NOT NULL
                 GROUP BY substr(timestamp, 1, 10), key_id;
                 INSERT OR REPLACE INTO budget_aggregates (period_kind, period_key, key_id, tokens, cost_usd)
                 SELECT 'month', substr(timestamp, 1, 7), key_id,
                        COALESCE(SUM(COALESCE(input_tokens, 0) + COALESCE(output_tokens, 0)), 0),
                        COALESCE(SUM(COALESCE(estimated_cost_usd, 0.0)), 0.0)
                 FROM usage_log
                 WHERE key_id IS NOT NULL
                 GROUP BY substr(timestamp, 1, 7), key_id;",
            )
            .map_err(|e| {
                Fault::internal("database migration v6 backfill failed")
                    .with_internal(e.to_string())
            })?;
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_idempotent_and_reach_v2() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        run_migrations(&conn).unwrap();
        let ver: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn carbon_f09_interrupted_alter_table_migration_recovers_cleanly() {
        let conn = Connection::open_in_memory().unwrap();
        run_migrations(&conn).unwrap();
        // Simulate a DB where v3 & v5 columns already exist but schema_version was rolled back to 2
        conn.execute("DELETE FROM schema_version WHERE version >= 3", [])
            .unwrap();
        run_migrations(&conn).unwrap();
        let ver: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, CURRENT_SCHEMA_VERSION);
    }
}
