use super::{AdminSession, CreatedClientKey, GatewayStore};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use rrouter_core::{ClientKeyRecord, Fault, GatewayResult, KeyProfile};
use rusqlite::{params, Connection, OptionalExtension};

use crate::crypto::{generate_client_key, generate_token, hash_secret};

impl GatewayStore {
    pub fn create_client_key(&self, profile: KeyProfile) -> GatewayResult<CreatedClientKey> {
        let (created, profile_json, now_str) = Self::prepare_client_key(profile)?;
        let id_c = created.record.id.clone();
        let kp_c = created.record.key_prefix.clone();
        let kh_c = created.record.key_hash.clone();
        self.worker.call(move |conn| {
            db_insert_client_key(conn, &id_c, &kp_c, &kh_c, &profile_json, &now_str)
        })?;
        self.reload_snapshot()?;
        Ok(created)
    }

    pub async fn create_client_key_async(
        &self,
        profile: KeyProfile,
    ) -> GatewayResult<CreatedClientKey> {
        let (created, profile_json, now_str) = Self::prepare_client_key(profile)?;
        let id_c = created.record.id.clone();
        let kp_c = created.record.key_prefix.clone();
        let kh_c = created.record.key_hash.clone();
        self.worker
            .call_async(move |conn| {
                db_insert_client_key(conn, &id_c, &kp_c, &kh_c, &profile_json, &now_str)
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(created)
    }

    fn prepare_client_key(
        mut profile: KeyProfile,
    ) -> GatewayResult<(CreatedClientKey, String, String)> {
        if profile.name.trim().is_empty() {
            return Err(Fault::bad_request("key profile name cannot be empty"));
        }
        let id = uuid::Uuid::new_v4().to_string();
        profile.key_id = id.clone();
        let raw_key = generate_client_key();
        let key_prefix = raw_key.chars().take(14).collect::<String>();
        let key_hash = hash_secret(&raw_key);
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let profile_json = serde_json::to_string(&profile).map_err(|e| {
            Fault::internal("serialize profile failed").with_internal(e.to_string())
        })?;
        Ok((
            CreatedClientKey {
                record: ClientKeyRecord {
                    id,
                    key_prefix,
                    key_hash,
                    active: true,
                    created_at: now,
                    revoked_at: None,
                    profile,
                },
                raw_key,
            },
            profile_json,
            now_str,
        ))
    }

    pub fn list_client_keys(&self) -> Vec<ClientKeyRecord> {
        let snap = self.snapshot();
        let mut items: Vec<_> = snap.keys_by_hash.values().cloned().collect();
        items.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        items
    }

    pub fn update_key_profile(
        &self,
        key_id: &str,
        mut profile: KeyProfile,
    ) -> GatewayResult<KeyProfile> {
        profile.key_id = key_id.to_string();
        let json = serde_json::to_string(&profile).map_err(|e| {
            Fault::internal("serialize profile failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let kid = key_id.to_string();
        let changed = self.worker.call(move |conn| {
            conn.execute(
                "UPDATE key_profiles SET profile_json = ?1, updated_at = ?2 WHERE key_id = ?3",
                params![json, now, kid],
            )
            .map_err(|e| {
                Fault::internal("failed to update key profile").with_internal(e.to_string())
            })
        })?;
        if changed == 0 {
            return Err(Fault::not_found("client key not found"));
        }
        self.reload_snapshot()?;
        Ok(profile)
    }

    pub async fn update_key_profile_async(
        &self,
        key_id: &str,
        mut profile: KeyProfile,
    ) -> GatewayResult<KeyProfile> {
        profile.key_id = key_id.to_string();
        let json = serde_json::to_string(&profile).map_err(|e| {
            Fault::internal("serialize profile failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let kid = key_id.to_string();
        let changed = self
            .worker
            .call_async(move |conn| {
                conn.execute(
                    "UPDATE key_profiles SET profile_json = ?1, updated_at = ?2 WHERE key_id = ?3",
                    params![json, now, kid],
                )
                .map_err(|e| {
                    Fault::internal("failed to update key profile").with_internal(e.to_string())
                })
            })
            .await?;
        if changed == 0 {
            return Err(Fault::not_found("client key not found"));
        }
        self.reload_snapshot_async().await?;
        Ok(profile)
    }

    pub fn revoke_client_key(&self, key_id: &str) -> GatewayResult<bool> {
        let now = Utc::now().to_rfc3339();
        let kid = key_id.to_string();
        let changed = self.worker.call(move |conn| {
            conn.execute(
                "UPDATE client_keys SET active = 0, revoked_at = ?1 WHERE id = ?2 AND active = 1",
                params![now, kid],
            )
            .map_err(|e| Fault::internal("failed to revoke key").with_internal(e.to_string()))
        })?;
        self.reload_snapshot()?;
        Ok(changed > 0)
    }

    pub async fn revoke_client_key_async(&self, key_id: &str) -> GatewayResult<bool> {
        let now = Utc::now().to_rfc3339();
        let kid = key_id.to_string();
        let changed = self
            .worker
            .call_async(move |conn| {
                conn.execute(
                    "UPDATE client_keys SET active = 0, revoked_at = ?1 WHERE id = ?2 AND active = 1",
                    params![now, kid],
                )
                .map_err(|e| Fault::internal("failed to revoke key").with_internal(e.to_string()))
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(changed > 0)
    }

    pub fn bulk_create_client_keys(
        &self,
        profiles: Vec<KeyProfile>,
    ) -> GatewayResult<Vec<CreatedClientKey>> {
        if profiles.is_empty() {
            return Ok(Vec::new());
        }
        for p in &profiles {
            if p.name.trim().is_empty() {
                return Err(Fault::bad_request("key profile name cannot be empty"));
            }
        }
        let now = Utc::now();
        let created = self
            .worker
            .call(move |conn| db_bulk_create_client_keys(conn, profiles, now))?;
        self.reload_snapshot()?;
        Ok(created)
    }

    pub async fn bulk_create_client_keys_async(
        &self,
        profiles: Vec<KeyProfile>,
    ) -> GatewayResult<Vec<CreatedClientKey>> {
        if profiles.is_empty() {
            return Ok(Vec::new());
        }
        for p in &profiles {
            if p.name.trim().is_empty() {
                return Err(Fault::bad_request("key profile name cannot be empty"));
            }
        }
        let now = Utc::now();
        let created = self
            .worker
            .call_async(move |conn| db_bulk_create_client_keys(conn, profiles, now))
            .await?;
        self.reload_snapshot_async().await?;
        Ok(created)
    }

    pub fn bulk_revoke_client_keys(&self, key_ids: &[String]) -> GatewayResult<usize> {
        if key_ids.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let ids = key_ids.to_vec();
        let revoked = self
            .worker
            .call(move |conn| db_bulk_revoke_client_keys(conn, &ids, &now))?;
        if revoked > 0 {
            self.reload_snapshot()?;
        }
        Ok(revoked)
    }

    pub async fn bulk_revoke_client_keys_async(&self, key_ids: &[String]) -> GatewayResult<usize> {
        if key_ids.is_empty() {
            return Ok(0);
        }
        let now = Utc::now().to_rfc3339();
        let ids = key_ids.to_vec();
        let revoked = self
            .worker
            .call_async(move |conn| db_bulk_revoke_client_keys(conn, &ids, &now))
            .await?;
        if revoked > 0 {
            self.reload_snapshot_async().await?;
        }
        Ok(revoked)
    }

    pub fn verify_client_key_checked(&self, raw_key: &str) -> Result<KeyProfile, &'static str> {
        let hash = hash_secret(raw_key);
        let snap = self.snapshot();
        let Some(rec) = snap.keys_by_hash.get(&hash) else {
            return Err("invalid");
        };
        if !rec.active {
            return Err("revoked");
        }
        if rec.profile.expires_at.is_some_and(|exp| exp <= Utc::now()) {
            return Err("expired");
        }
        Ok(rec.profile.clone())
    }

    pub fn verify_client_key(&self, raw_key: &str) -> Option<KeyProfile> {
        self.verify_client_key_checked(raw_key).ok()
    }

    pub fn create_admin_session(
        &self,
        username: &str,
        ttl_hours: i64,
    ) -> GatewayResult<(String, AdminSession)> {
        let raw_token = generate_token();
        let token_hash = hash_secret(&raw_token);
        let csrf_token = generate_token();
        let now = Utc::now();
        let expires_at = now + ChronoDuration::hours(ttl_hours.max(1));
        let uname = username.to_string();
        let csrf_c = csrf_token.clone();
        self.worker.call(move |conn| {
            conn.execute(
                "INSERT INTO admin_sessions (token_hash, csrf_token, username, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![token_hash, csrf_c, uname, now.to_rfc3339(), expires_at.to_rfc3339()],
            )
            .map_err(|e| Fault::internal("failed to create admin session").with_internal(e.to_string()))?;
            Ok(())
        })?;
        Ok((
            raw_token,
            AdminSession {
                username: username.to_string(),
                csrf_token,
                expires_at,
            },
        ))
    }

    pub async fn create_admin_session_async(
        &self,
        username: &str,
        ttl_hours: i64,
    ) -> GatewayResult<(String, AdminSession)> {
        let raw_token = generate_token();
        let token_hash = hash_secret(&raw_token);
        let csrf_token = generate_token();
        let now = Utc::now();
        let expires_at = now + ChronoDuration::hours(ttl_hours.max(1));
        let uname = username.to_string();
        let csrf_c = csrf_token.clone();
        self.worker
            .call_async(move |conn| {
                conn.execute(
                    "INSERT INTO admin_sessions (token_hash, csrf_token, username, created_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        token_hash,
                        csrf_c,
                        uname,
                        now.to_rfc3339(),
                        expires_at.to_rfc3339()
                    ],
                )
                .map_err(|e| {
                    Fault::internal("failed to create admin session").with_internal(e.to_string())
                })?;
                Ok(())
            })
            .await?;
        Ok((
            raw_token,
            AdminSession {
                username: username.to_string(),
                csrf_token,
                expires_at,
            },
        ))
    }

    pub fn verify_admin_session(&self, raw_token: &str) -> GatewayResult<Option<AdminSession>> {
        let token_hash = hash_secret(raw_token);
        let now = Utc::now().to_rfc3339();
        self.read_pool
            .call(move |conn| db_verify_admin_session(conn, &token_hash, &now))
    }

    pub async fn verify_admin_session_async(
        &self,
        raw_token: &str,
    ) -> GatewayResult<Option<AdminSession>> {
        let token_hash = hash_secret(raw_token);
        let now = Utc::now().to_rfc3339();
        self.read_pool
            .call_async(move |conn| db_verify_admin_session(conn, &token_hash, &now))
            .await
    }

    pub fn delete_admin_session(&self, raw_token: &str) -> GatewayResult<()> {
        let token_hash = hash_secret(raw_token);
        self.worker.dispatch(move |conn| {
            let _ = conn.execute(
                "DELETE FROM admin_sessions WHERE token_hash = ?1",
                params![token_hash],
            );
        });
        Ok(())
    }
}

fn db_insert_client_key(
    conn: &mut Connection,
    id: &str,
    key_prefix: &str,
    key_hash: &str,
    profile_json: &str,
    now_str: &str,
) -> GatewayResult<()> {
    let tx = conn
        .transaction()
        .map_err(|e| Fault::internal("tx start failed").with_internal(e.to_string()))?;
    tx.execute(
        "INSERT INTO client_keys (id, key_prefix, key_hash, active, created_at)
         VALUES (?1, ?2, ?3, 1, ?4)",
        params![id, key_prefix, key_hash, now_str],
    )
    .map_err(|e| Fault::internal("failed to create client key").with_internal(e.to_string()))?;
    tx.execute(
        "INSERT INTO key_profiles (key_id, profile_json, updated_at)
         VALUES (?1, ?2, ?3)",
        params![id, profile_json, now_str],
    )
    .map_err(|e| Fault::internal("failed to create key profile").with_internal(e.to_string()))?;
    tx.commit()
        .map_err(|e| Fault::internal("tx commit failed").with_internal(e.to_string()))?;
    Ok(())
}

fn db_bulk_create_client_keys(
    conn: &mut Connection,
    profiles: Vec<KeyProfile>,
    now: DateTime<Utc>,
) -> GatewayResult<Vec<CreatedClientKey>> {
    let now_str = now.to_rfc3339();
    let mut out = Vec::with_capacity(profiles.len());
    let tx = conn
        .transaction()
        .map_err(|e| Fault::internal("tx start failed").with_internal(e.to_string()))?;
    for mut profile in profiles {
        let id = uuid::Uuid::new_v4().to_string();
        profile.key_id = id.clone();
        let raw_key = generate_client_key();
        let key_prefix = raw_key.chars().take(14).collect::<String>();
        let key_hash = hash_secret(&raw_key);
        let profile_json = serde_json::to_string(&profile).map_err(|e| {
            Fault::internal("serialize profile failed").with_internal(e.to_string())
        })?;

        tx.execute(
            "INSERT INTO client_keys (id, key_prefix, key_hash, active, created_at)
             VALUES (?1, ?2, ?3, 1, ?4)",
            params![id, key_prefix, key_hash, now_str],
        )
        .map_err(|e| Fault::internal("failed to create client key").with_internal(e.to_string()))?;
        tx.execute(
            "INSERT INTO key_profiles (key_id, profile_json, updated_at)
             VALUES (?1, ?2, ?3)",
            params![id, profile_json, now_str],
        )
        .map_err(|e| {
            Fault::internal("failed to create key profile").with_internal(e.to_string())
        })?;

        out.push(CreatedClientKey {
            record: ClientKeyRecord {
                id,
                key_prefix,
                key_hash,
                active: true,
                created_at: now,
                revoked_at: None,
                profile,
            },
            raw_key,
        });
    }
    tx.commit()
        .map_err(|e| Fault::internal("tx commit failed").with_internal(e.to_string()))?;
    Ok(out)
}

fn db_bulk_revoke_client_keys(
    conn: &mut Connection,
    ids: &[String],
    now: &str,
) -> GatewayResult<usize> {
    let mut count = 0usize;
    let tx = conn
        .transaction()
        .map_err(|e| Fault::internal("tx start failed").with_internal(e.to_string()))?;
    for id in ids {
        let c = tx
            .execute(
                "UPDATE client_keys SET active = 0, revoked_at = ?1 WHERE id = ?2 AND active = 1",
                params![now, id],
            )
            .map_err(|e| Fault::internal("failed to revoke key").with_internal(e.to_string()))?;
        count += c;
    }
    tx.commit()
        .map_err(|e| Fault::internal("tx commit failed").with_internal(e.to_string()))?;
    Ok(count)
}

fn db_verify_admin_session(
    conn: &mut Connection,
    token_hash: &str,
    now: &str,
) -> GatewayResult<Option<AdminSession>> {
    conn.query_row(
        "SELECT username, csrf_token, expires_at FROM admin_sessions WHERE token_hash = ?1 AND expires_at > ?2",
        params![token_hash, now],
        |row| {
            let exp_raw: String = row.get(2)?;
            Ok(AdminSession {
                username: row.get(0)?,
                csrf_token: row.get(1)?,
                expires_at: DateTime::parse_from_rfc3339(&exp_raw)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            })
        },
    )
    .optional()
    .map_err(|e| Fault::internal("admin session lookup failed").with_internal(e.to_string()))
}
