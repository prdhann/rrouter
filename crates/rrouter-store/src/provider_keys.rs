use chrono::{DateTime, Utc};
use rrouter_core::{
    keypool::parse_bulk_checked, mask_last4, Fault, GatewayResult, ProviderConfig,
    ProviderKeyRecord, ProviderKeyStatus,
};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use crate::crypto::{hash_secret, SecretCipher};
use crate::store::GatewayStore;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkKeyPreviewItem {
    pub label: String,
    pub last4: String,
    pub already_exists: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BulkKeyPreview {
    pub valid: Vec<BulkKeyPreviewItem>,

    pub duplicate_lines: Vec<usize>,

    pub existing_count: usize,

    pub invalid_lines: Vec<usize>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct BulkKeyImportOptions {
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub rpm_limit: u32,
    #[serde(default)]
    pub tpm_limit: u64,
    #[serde(default)]
    pub quota_limit_usd: Option<f64>,
}

fn default_weight() -> u32 {
    1
}

impl Default for BulkKeyImportOptions {
    fn default() -> Self {
        Self {
            priority: 0,
            weight: 1,
            rpm_limit: 0,
            tpm_limit: 0,
            quota_limit_usd: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkKeyImportResult {
    pub imported: usize,
    pub skipped_existing: usize,
    pub duplicate_lines: Vec<usize>,
    pub invalid_lines: Vec<usize>,
    pub keys: Vec<ProviderKeyRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderKeyPatch {
    pub label: Option<String>,
    pub priority: Option<i32>,
    pub weight: Option<u32>,
    pub rpm_limit: Option<u32>,
    pub tpm_limit: Option<u64>,
    pub quota_limit_usd: Option<Option<f64>>,
    pub status: Option<ProviderKeyStatus>,
    pub disable_reason: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum BulkKeyAction {
    Enable,
    Disable {
        #[serde(default)]
        reason: Option<String>,
    },
    Delete,
}

pub(crate) fn normalize_base_url(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

pub(crate) fn fingerprint_from_secret_ref(
    cipher: &SecretCipher,
    secret_ref: &str,
) -> (String, String) {
    let trimmed = secret_ref.trim();
    if let Ok(Some(raw)) = cipher.resolve(trimmed) {
        return (hash_secret(&raw), mask_last4(&raw));
    }
    if let Some(var_name) = trimmed.strip_prefix("env:") {
        let var_name = var_name.trim();
        return (
            hash_secret(&format!("env:{var_name}")),
            mask_last4(var_name),
        );
    }
    (hash_secret(trimmed), "****".to_string())
}

pub(crate) fn migrate_legacy_provider_secrets(
    conn: &mut Connection,
    cipher: &SecretCipher,
) -> GatewayResult<usize> {
    let mut legacy_rows: Vec<(String, ProviderConfig)> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, config_json FROM providers")
            .map_err(|e| {
                Fault::internal("legacy provider query failed").with_internal(e.to_string())
            })?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| {
                Fault::internal("legacy provider query failed").with_internal(e.to_string())
            })?;
        for r in rows {
            let (id, raw_json) = r.map_err(|e| {
                Fault::internal("legacy provider row failed").with_internal(e.to_string())
            })?;
            let cfg: ProviderConfig = serde_json::from_str(&raw_json).map_err(|e| {
                Fault::internal("invalid provider json during migration")
                    .with_internal(e.to_string())
            })?;
            if !cfg.secret_ref.trim().is_empty() {
                legacy_rows.push((id, cfg));
            }
        }
    }

    if legacy_rows.is_empty() {
        return Ok(0);
    }

    let now = Utc::now().to_rfc3339();
    let tx = conn.transaction().map_err(|e| {
        Fault::internal("failed to start legacy secret migration tx").with_internal(e.to_string())
    })?;

    let mut migrated = 0usize;
    for (id, mut cfg) in legacy_rows {
        let sref = cfg.secret_ref.trim().to_string();
        let (secret_hash, last4) = fingerprint_from_secret_ref(cipher, &sref);
        let key_id = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT OR IGNORE INTO provider_keys (
                id, provider_id, label, secret_ref, secret_hash, last4,
                priority, weight, rpm_limit, tpm_limit, quota_limit_usd,
                status, disable_reason, created_at, updated_at
             ) VALUES (?1, ?2, 'key-1', ?3, ?4, ?5, 0, 1, 0, 0, NULL, 'active', NULL, ?6, ?6)",
            params![key_id, id, sref, secret_hash, last4, now],
        )
        .map_err(|e| {
            Fault::internal("failed to insert migrated provider key").with_internal(e.to_string())
        })?;

        cfg.secret_ref.clear();
        let cleaned_json = serde_json::to_string(&cfg).map_err(|e| {
            Fault::internal("failed to serialize migrated provider").with_internal(e.to_string())
        })?;
        tx.execute(
            "UPDATE providers SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
            params![cleaned_json, now, id],
        )
        .map_err(|e| {
            Fault::internal("failed to clear legacy provider secret_ref")
                .with_internal(e.to_string())
        })?;
        migrated += 1;
    }

    tx.commit().map_err(|e| {
        Fault::internal("failed to commit legacy secret migration").with_internal(e.to_string())
    })?;
    Ok(migrated)
}

pub(crate) fn load_all_provider_keys(
    conn: &Connection,
) -> GatewayResult<HashMap<String, Vec<ProviderKeyRecord>>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, provider_id, label, secret_ref, secret_hash, last4,
                    priority, weight, rpm_limit, tpm_limit, quota_limit_usd,
                    status, disable_reason, created_at, updated_at
             FROM provider_keys
             ORDER BY priority ASC, rowid ASC",
        )
        .map_err(|e| Fault::internal("provider_keys query failed").with_internal(e.to_string()))?;

    let rows = stmt
        .query_map([], row_to_provider_key)
        .map_err(|e| Fault::internal("provider_keys query failed").with_internal(e.to_string()))?;

    let mut grouped: HashMap<String, Vec<ProviderKeyRecord>> = HashMap::new();
    for r in rows {
        let rec = r.map_err(|e| {
            Fault::internal("provider_keys row read failed").with_internal(e.to_string())
        })?;
        grouped
            .entry(rec.provider_id.clone())
            .or_default()
            .push(rec);
    }
    Ok(grouped)
}

fn row_to_provider_key(row: &rusqlite::Row<'_>) -> rusqlite::Result<ProviderKeyRecord> {
    let status_raw: String = row.get(11)?;
    let created_raw: String = row.get(13)?;
    let updated_raw: String = row.get(14)?;
    Ok(ProviderKeyRecord {
        id: row.get(0)?,
        provider_id: row.get(1)?,
        label: row.get(2)?,
        secret_ref: row.get(3)?,
        secret_hash: row.get(4)?,
        last4: row.get(5)?,
        priority: row.get::<_, i64>(6)? as i32,
        weight: (row.get::<_, i64>(7)?.max(1)) as u32,
        rpm_limit: (row.get::<_, i64>(8)?.max(0)) as u32,
        tpm_limit: (row.get::<_, i64>(9)?.max(0)) as u64,
        quota_limit_usd: row.get(10)?,
        status: ProviderKeyStatus::from_db(&status_raw),
        disable_reason: row.get(12)?,
        created_at: DateTime::parse_from_rfc3339(&created_raw)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
        updated_at: DateTime::parse_from_rfc3339(&updated_raw)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now()),
    })
}

struct PreparedBulkKey {
    id: String,
    label: String,
    secret_ref: String,
    secret_hash: String,
    last4: String,
}

fn db_insert_bulk_provider_keys(
    conn: &mut Connection,
    pid: &str,
    prepared: Vec<PreparedBulkKey>,
    opts: &BulkKeyImportOptions,
    weight: u32,
    now: DateTime<Utc>,
    now_s: &str,
) -> GatewayResult<(usize, usize, Vec<ProviderKeyRecord>)> {
    let mut imported = 0usize;
    let mut skipped_existing = 0usize;
    let mut created_records = Vec::new();

    let tx = conn.transaction().map_err(|e| {
        Fault::internal("failed to start bulk key import tx").with_internal(e.to_string())
    })?;

    let existing_total: usize = tx
        .query_row(
            "SELECT COUNT(*) FROM provider_keys WHERE provider_id = ?1",
            params![pid],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| {
            Fault::internal("failed to count provider keys").with_internal(e.to_string())
        })? as usize;

    for p in prepared {
        let label = if p.label.starts_with("key-") && existing_total > 0 {
            format!("key-{}", existing_total + imported + 1)
        } else {
            p.label
        };
        let changed = tx
            .execute(
                "INSERT OR IGNORE INTO provider_keys (
                    id, provider_id, label, secret_ref, secret_hash, last4,
                    priority, weight, rpm_limit, tpm_limit, quota_limit_usd,
                    status, disable_reason, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'active', NULL, ?12, ?12)",
                params![
                    p.id,
                    pid,
                    label,
                    p.secret_ref,
                    p.secret_hash,
                    p.last4,
                    opts.priority as i64,
                    weight as i64,
                    opts.rpm_limit as i64,
                    opts.tpm_limit as i64,
                    opts.quota_limit_usd,
                    now_s,
                ],
            )
            .map_err(|e| {
                Fault::internal("failed to insert provider key").with_internal(e.to_string())
            })?;

        if changed > 0 {
            imported += 1;
            created_records.push(ProviderKeyRecord {
                id: p.id,
                provider_id: pid.to_string(),
                label,
                secret_ref: p.secret_ref,
                secret_hash: p.secret_hash,
                last4: p.last4,
                priority: opts.priority,
                weight,
                rpm_limit: opts.rpm_limit,
                tpm_limit: opts.tpm_limit,
                quota_limit_usd: opts.quota_limit_usd,
                status: ProviderKeyStatus::Active,
                disable_reason: None,
                created_at: now,
                updated_at: now,
            });
        } else {
            skipped_existing += 1;
        }
    }

    tx.commit().map_err(|e| {
        Fault::internal("failed to commit bulk key import").with_internal(e.to_string())
    })?;
    Ok((imported, skipped_existing, created_records))
}

fn db_update_provider_key(conn: &mut Connection, to_save: &ProviderKeyRecord) -> GatewayResult<()> {
    conn.execute(
        "UPDATE provider_keys
         SET label = ?1, priority = ?2, weight = ?3, rpm_limit = ?4, tpm_limit = ?5,
             quota_limit_usd = ?6, status = ?7, disable_reason = ?8, updated_at = ?9
         WHERE id = ?10",
        params![
            to_save.label,
            to_save.priority as i64,
            to_save.weight as i64,
            to_save.rpm_limit as i64,
            to_save.tpm_limit as i64,
            to_save.quota_limit_usd,
            to_save.status.as_str(),
            to_save.disable_reason,
            to_save.updated_at.to_rfc3339(),
            to_save.id,
        ],
    )
    .map_err(|e| Fault::internal("failed to update provider key").with_internal(e.to_string()))?;
    Ok(())
}

fn db_set_provider_key_status(
    conn: &mut Connection,
    kid: &str,
    status: ProviderKeyStatus,
    reason: Option<&str>,
    now: &str,
) -> GatewayResult<usize> {
    conn.execute(
        "UPDATE provider_keys SET status = ?1, disable_reason = ?2, updated_at = ?3 WHERE id = ?4",
        params![status.as_str(), reason, now, kid],
    )
    .map_err(|e| {
        Fault::internal("failed to update provider key status").with_internal(e.to_string())
    })
}

fn db_bulk_provider_key_action(
    conn: &mut Connection,
    pid: &str,
    ids: &[String],
    action: &BulkKeyAction,
    now: &str,
) -> GatewayResult<usize> {
    let mut count = 0usize;
    let tx = conn.transaction().map_err(|e| {
        Fault::internal("failed to start bulk key action tx").with_internal(e.to_string())
    })?;
    for kid in ids {
        let c = match action {
            BulkKeyAction::Enable => tx.execute(
                "UPDATE provider_keys SET status = 'active', disable_reason = NULL, updated_at = ?1
                 WHERE id = ?2 AND provider_id = ?3",
                params![now, kid, pid],
            ),
            BulkKeyAction::Disable { reason } => tx.execute(
                "UPDATE provider_keys SET status = 'disabled', disable_reason = ?1, updated_at = ?2
                 WHERE id = ?3 AND provider_id = ?4",
                params![
                    reason.as_deref().unwrap_or("disabled by admin"),
                    now,
                    kid,
                    pid
                ],
            ),
            BulkKeyAction::Delete => tx.execute(
                "DELETE FROM provider_keys WHERE id = ?1 AND provider_id = ?2",
                params![kid, pid],
            ),
        }
        .map_err(|e| {
            Fault::internal("bulk provider key action failed").with_internal(e.to_string())
        })?;
        count += c;
    }
    tx.commit().map_err(|e| {
        Fault::internal("failed to commit bulk key action").with_internal(e.to_string())
    })?;
    Ok(count)
}

impl GatewayStore {
    pub fn list_provider_keys(&self, provider_id: &str) -> Vec<ProviderKeyRecord> {
        let snap = self.snapshot();
        snap.provider_keys
            .get(provider_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn get_provider_key(&self, key_id: &str) -> Option<ProviderKeyRecord> {
        let snap = self.snapshot();
        snap.provider_keys
            .values()
            .flat_map(|v| v.iter())
            .find(|k| k.id == key_id)
            .cloned()
    }

    pub fn preview_bulk_provider_keys(
        &self,
        provider_id: &str,
        raw_input: &str,
    ) -> GatewayResult<BulkKeyPreview> {
        let snap = self.snapshot();
        if !snap.providers.contains_key(provider_id) {
            return Err(Fault::not_found(format!(
                "provider `{provider_id}` not found"
            )));
        }
        let existing_hashes: HashSet<String> = snap
            .provider_keys
            .get(provider_id)
            .map(|keys| keys.iter().map(|k| k.secret_hash.clone()).collect())
            .unwrap_or_default();

        let parsed = parse_bulk_checked(raw_input)?;
        let mut valid = Vec::with_capacity(parsed.keys.len());
        let mut existing_count = 0usize;

        for item in parsed.keys {
            let h = hash_secret(&item.secret);
            let already_exists = existing_hashes.contains(&h);
            if already_exists {
                existing_count += 1;
            }
            valid.push(BulkKeyPreviewItem {
                label: item.label,
                last4: mask_last4(&item.secret),
                already_exists,
            });
        }

        Ok(BulkKeyPreview {
            valid,
            duplicate_lines: parsed.duplicates,
            existing_count,
            invalid_lines: parsed.invalid,
        })
    }

    fn prepare_bulk_keys(
        &self,
        provider_id: &str,
        raw_input: &str,
    ) -> GatewayResult<(Vec<PreparedBulkKey>, Vec<usize>, Vec<usize>)> {
        if !self.snapshot().providers.contains_key(provider_id) {
            return Err(Fault::not_found(format!(
                "provider `{provider_id}` not found"
            )));
        }

        let parsed = parse_bulk_checked(raw_input)?;
        let mut prepared = Vec::with_capacity(parsed.keys.len());
        for item in parsed.keys {
            let (secret_ref, secret_hash, last4) = if item.secret.starts_with("env:") {
                self.cipher().validate_ref(&item.secret)?;
                let (h, l4) = fingerprint_from_secret_ref(self.cipher(), &item.secret);
                (item.secret, h, l4)
            } else {
                let enc = self.cipher().encrypt(&item.secret)?;
                let h = hash_secret(&item.secret);
                let l4 = mask_last4(&item.secret);
                (enc, h, l4)
            };
            prepared.push(PreparedBulkKey {
                id: uuid::Uuid::new_v4().to_string(),
                label: item.label,
                secret_ref,
                secret_hash,
                last4,
            });
        }
        Ok((prepared, parsed.duplicates, parsed.invalid))
    }

    pub fn import_bulk_provider_keys(
        &self,
        provider_id: &str,
        raw_input: &str,
        opts: BulkKeyImportOptions,
    ) -> GatewayResult<BulkKeyImportResult> {
        let (prepared, duplicate_lines, invalid_lines) =
            self.prepare_bulk_keys(provider_id, raw_input)?;
        let weight = opts.weight.max(1);
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let pid = provider_id.to_string();
        let (imported, skipped_existing, keys) = self.worker().call(move |conn| {
            db_insert_bulk_provider_keys(conn, &pid, prepared, &opts, weight, now, &now_s)
        })?;
        self.reload_snapshot()?;
        Ok(BulkKeyImportResult {
            imported,
            skipped_existing,
            duplicate_lines,
            invalid_lines,
            keys,
        })
    }

    pub async fn import_bulk_provider_keys_async(
        &self,
        provider_id: &str,
        raw_input: &str,
        opts: BulkKeyImportOptions,
    ) -> GatewayResult<BulkKeyImportResult> {
        let (prepared, duplicate_lines, invalid_lines) =
            self.prepare_bulk_keys(provider_id, raw_input)?;
        let weight = opts.weight.max(1);
        let now = Utc::now();
        let now_s = now.to_rfc3339();
        let pid = provider_id.to_string();
        let (imported, skipped_existing, keys) = self
            .worker()
            .call_async(move |conn| {
                db_insert_bulk_provider_keys(conn, &pid, prepared, &opts, weight, now, &now_s)
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(BulkKeyImportResult {
            imported,
            skipped_existing,
            duplicate_lines,
            invalid_lines,
            keys,
        })
    }

    fn apply_provider_key_patch(
        &self,
        key_id: &str,
        patch: ProviderKeyPatch,
    ) -> GatewayResult<ProviderKeyRecord> {
        let mut current = self
            .get_provider_key(key_id)
            .ok_or_else(|| Fault::not_found("provider key not found"))?;

        if let Some(label) = patch.label {
            let trimmed = label.trim();
            if trimmed.is_empty() {
                return Err(Fault::bad_request("provider key label cannot be empty"));
            }
            current.label = trimmed.to_string();
        }
        if let Some(priority) = patch.priority {
            current.priority = priority;
        }
        if let Some(weight) = patch.weight {
            current.weight = weight.max(1);
        }
        if let Some(rpm) = patch.rpm_limit {
            current.rpm_limit = rpm;
        }
        if let Some(tpm) = patch.tpm_limit {
            current.tpm_limit = tpm;
        }
        if let Some(quota) = patch.quota_limit_usd {
            current.quota_limit_usd = quota;
        }
        if let Some(status) = patch.status {
            current.status = status;
            if status == ProviderKeyStatus::Active && patch.disable_reason.is_none() {
                current.disable_reason = None;
            }
        }
        if let Some(reason) = patch.disable_reason {
            current.disable_reason = reason;
        }
        current.updated_at = Utc::now();
        Ok(current)
    }

    pub fn update_provider_key(
        &self,
        key_id: &str,
        patch: ProviderKeyPatch,
    ) -> GatewayResult<ProviderKeyRecord> {
        let current = self.apply_provider_key_patch(key_id, patch)?;
        let to_save = current.clone();
        self.worker()
            .call(move |conn| db_update_provider_key(conn, &to_save))?;
        self.reload_snapshot()?;
        Ok(current)
    }

    pub async fn update_provider_key_async(
        &self,
        key_id: &str,
        patch: ProviderKeyPatch,
    ) -> GatewayResult<ProviderKeyRecord> {
        let current = self.apply_provider_key_patch(key_id, patch)?;
        let to_save = current.clone();
        self.worker()
            .call_async(move |conn| db_update_provider_key(conn, &to_save))
            .await?;
        self.reload_snapshot_async().await?;
        Ok(current)
    }

    pub fn set_provider_key_status(
        &self,
        key_id: &str,
        status: ProviderKeyStatus,
        reason: Option<&str>,
    ) -> GatewayResult<bool> {
        let now = Utc::now().to_rfc3339();
        let kid = key_id.to_string();
        let r_opt = reason.map(str::to_string);
        let changed = self.worker().call(move |conn| {
            db_set_provider_key_status(conn, &kid, status, r_opt.as_deref(), &now)
        })?;
        if changed > 0 {
            self.reload_snapshot()?;
        }
        Ok(changed > 0)
    }

    pub async fn set_provider_key_status_async(
        &self,
        key_id: &str,
        status: ProviderKeyStatus,
        reason: Option<&str>,
    ) -> GatewayResult<bool> {
        let now = Utc::now().to_rfc3339();
        let kid = key_id.to_string();
        let r_opt = reason.map(str::to_string);
        let changed = self
            .worker()
            .call_async(move |conn| {
                db_set_provider_key_status(conn, &kid, status, r_opt.as_deref(), &now)
            })
            .await?;
        if changed > 0 {
            self.reload_snapshot_async().await?;
        }
        Ok(changed > 0)
    }

    pub fn bulk_provider_key_action(
        &self,
        provider_id: &str,
        key_ids: &[String],
        action: BulkKeyAction,
    ) -> GatewayResult<usize> {
        if key_ids.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let pid = provider_id.to_string();
        let ids = key_ids.to_vec();
        let affected = self
            .worker()
            .call(move |conn| db_bulk_provider_key_action(conn, &pid, &ids, &action, &now))?;
        if affected > 0 {
            self.reload_snapshot()?;
        }
        Ok(affected)
    }

    pub async fn bulk_provider_key_action_async(
        &self,
        provider_id: &str,
        key_ids: &[String],
        action: BulkKeyAction,
    ) -> GatewayResult<usize> {
        if key_ids.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let pid = provider_id.to_string();
        let ids = key_ids.to_vec();
        let affected = self
            .worker()
            .call_async(move |conn| db_bulk_provider_key_action(conn, &pid, &ids, &action, &now))
            .await?;
        if affected > 0 {
            self.reload_snapshot_async().await?;
        }
        Ok(affected)
    }

    pub fn delete_provider_key(&self, key_id: &str) -> GatewayResult<bool> {
        let kid = key_id.to_string();
        let changed = self.worker().call(move |conn| {
            conn.execute("DELETE FROM provider_keys WHERE id = ?1", params![kid])
                .map_err(|e| {
                    Fault::internal("failed to delete provider key").with_internal(e.to_string())
                })
        })?;
        if changed > 0 {
            self.reload_snapshot()?;
        }
        Ok(changed > 0)
    }

    pub async fn delete_provider_key_async(&self, key_id: &str) -> GatewayResult<bool> {
        let kid = key_id.to_string();
        let changed = self
            .worker()
            .call_async(move |conn| {
                conn.execute("DELETE FROM provider_keys WHERE id = ?1", params![kid])
                    .map_err(|e| {
                        Fault::internal("failed to delete provider key")
                            .with_internal(e.to_string())
                    })
            })
            .await?;
        if changed > 0 {
            self.reload_snapshot_async().await?;
        }
        Ok(changed > 0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::migrations::run_migrations;
    use rrouter_core::{ApiFormat, BootConfig, TimeoutPolicy, VendorPreset};

    fn test_boot(db_path: &str) -> BootConfig {
        BootConfig {
            db_path: db_path.to_string(),
            ..BootConfig::default()
        }
    }

    #[test]
    fn legacy_provider_secret_ref_migrates_to_key1_and_clears_column() {
        let tmp = std::env::temp_dir().join(format!("rr-b1-mig-{}.db", uuid::Uuid::new_v4()));
        let cipher = SecretCipher::from_passphrase("master-b1");
        let enc_secret = cipher.encrypt("sk-legacy-secret-9876").unwrap();

        {
            let conn = Connection::open(&tmp).unwrap();
            run_migrations(&conn).unwrap();
            let legacy_provider = ProviderConfig {
                id: "openai".into(),
                name: "OpenAI".into(),
                preset: VendorPreset::OpenAi,
                format: ApiFormat::OpenAiChat,
                base_url: "https://api.openai.com".into(),
                secret_ref: enc_secret,
                models: vec!["gpt-4o".into()],
                ..ProviderConfig::default()
            };
            conn.execute(
                "INSERT INTO providers (id, config_json, updated_at) VALUES (?1, ?2, ?3)",
                params![
                    "openai",
                    serde_json::to_string(&legacy_provider).unwrap(),
                    Utc::now().to_rfc3339()
                ],
            )
            .unwrap();
        }

        let store = GatewayStore::open(&test_boot(&tmp.to_string_lossy()), cipher).unwrap();
        let providers = store.list_providers();
        assert_eq!(providers.len(), 1);
        assert!(
            providers[0].secret_ref.is_empty(),
            "legacy secret_ref must be cleared after migration"
        );

        let keys = store.list_provider_keys("openai");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].label, "key-1");
        assert_eq!(keys[0].last4, "9876");
        assert_eq!(keys[0].status, ProviderKeyStatus::Active);
        assert_eq!(
            store
                .cipher()
                .resolve(&keys[0].secret_ref)
                .unwrap()
                .as_deref(),
            Some("sk-legacy-secret-9876")
        );

        let dbg_out = format!("{:?}", keys[0]);
        assert!(!dbg_out.contains("sk-legacy-secret-9876"));
        assert!(!dbg_out.contains("enc:"));
        let json_out = serde_json::to_string(&keys[0]).unwrap();
        assert!(!json_out.contains("sk-legacy-secret-9876"));
        assert!(!json_out.contains("enc:"));
        assert!(!json_out.contains("secret_ref"));
        let toml_out = store.export_toml().unwrap();
        assert!(!toml_out.contains("sk-legacy-secret-9876"));
        assert!(!toml_out.contains("enc:"));

        let _ = std::fs::remove_file(tmp);
    }

    #[test]
    fn bulk_preview_import_dedupe_and_bulk_actions() {
        let store = GatewayStore::open(
            &test_boot(":memory:"),
            SecretCipher::from_passphrase("master-bulk"),
        )
        .unwrap();
        store
            .upsert_provider(
                ProviderConfig {
                    id: "groq".into(),
                    name: "Groq".into(),
                    preset: VendorPreset::Groq,
                    format: ApiFormat::OpenAiChat,
                    base_url: "https://api.groq.com/openai".into(),
                    ..ProviderConfig::default()
                },
                None,
            )
            .unwrap();

        let batch1 =
            "# comment\ngsk_alpha_1111\nteam-b, gsk_beta_2222\ngsk_alpha_1111\nbad line here\n";
        let preview = store.preview_bulk_provider_keys("groq", batch1).unwrap();
        assert_eq!(preview.valid.len(), 2);
        assert_eq!(preview.valid[0].last4, "1111");
        assert_eq!(preview.valid[1].label, "team-b");
        assert_eq!(preview.valid[1].last4, "2222");
        assert_eq!(preview.duplicate_lines, vec![4]);
        assert_eq!(preview.invalid_lines, vec![5]);
        assert_eq!(preview.existing_count, 0);

        let res1 = store
            .import_bulk_provider_keys(
                "groq",
                batch1,
                BulkKeyImportOptions {
                    priority: 1,
                    weight: 3,
                    rpm_limit: 30,
                    tpm_limit: 60_000,
                    quota_limit_usd: Some(10.0),
                },
            )
            .unwrap();
        assert_eq!(res1.imported, 2);
        assert_eq!(res1.skipped_existing, 0);

        let batch2 = "gsk_beta_2222\ngsk_gamma_3333\n";
        let preview2 = store.preview_bulk_provider_keys("groq", batch2).unwrap();
        assert_eq!(preview2.existing_count, 1);
        assert!(preview2.valid[0].already_exists);
        assert!(!preview2.valid[1].already_exists);

        let res2 = store
            .import_bulk_provider_keys("groq", batch2, BulkKeyImportOptions::default())
            .unwrap();
        assert_eq!(res2.imported, 1);
        assert_eq!(res2.skipped_existing, 1);

        let all_keys = store.list_provider_keys("groq");
        assert_eq!(all_keys.len(), 3);

        let ids: Vec<String> = all_keys.iter().take(2).map(|k| k.id.clone()).collect();
        let disabled = store
            .bulk_provider_key_action(
                "groq",
                &ids,
                BulkKeyAction::Disable {
                    reason: Some("401 unauthorized".into()),
                },
            )
            .unwrap();
        assert_eq!(disabled, 2);
        assert_eq!(
            store.get_provider_key(&ids[0]).unwrap().status,
            ProviderKeyStatus::Disabled
        );

        let enabled = store
            .bulk_provider_key_action("groq", &ids, BulkKeyAction::Enable)
            .unwrap();
        assert_eq!(enabled, 2);
        assert_eq!(
            store.get_provider_key(&ids[0]).unwrap().status,
            ProviderKeyStatus::Active
        );
    }

    #[test]
    fn base_url_change_requires_key_reentry_or_wipe_confirmation() {
        let mut boot = test_boot(":memory:");
        boot.allowed_base_url_hosts = vec!["127.0.0.1".into()];
        let store = GatewayStore::open(&boot, SecretCipher::from_passphrase("master-url")).unwrap();
        let base_provider = ProviderConfig {
            id: "openai".into(),
            name: "OpenAI".into(),
            preset: VendorPreset::OpenAi,
            format: ApiFormat::OpenAiChat,
            base_url: "https://api.openai.com".into(),
            timeouts: TimeoutPolicy::default(),
            ..ProviderConfig::default()
        };
        store
            .upsert_provider(base_provider.clone(), Some("sk-original-key-1234"))
            .unwrap();
        assert_eq!(store.list_provider_keys("openai").len(), 1);

        let mut changed_url = base_provider.clone();
        changed_url.base_url = "https://evil.example.com".into();
        let err = store
            .upsert_provider(changed_url.clone(), None)
            .unwrap_err();
        assert_eq!(err.status.as_u16(), 400);
        assert_eq!(store.list_provider_keys("openai")[0].last4, "1234");

        store
            .upsert_provider(changed_url.clone(), Some("sk-replacement-key-5678"))
            .unwrap();
        let keys_after_replace = store.list_provider_keys("openai");
        assert_eq!(keys_after_replace.len(), 1);
        assert_eq!(keys_after_replace[0].last4, "5678");

        let mut third_url = changed_url;
        third_url.base_url = "http://127.0.0.1:11434".into();
        store
            .upsert_provider_with_options(third_url, None, true)
            .unwrap();
        assert!(store.list_provider_keys("openai").is_empty());
    }
}
