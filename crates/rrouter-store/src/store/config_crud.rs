use super::GatewayStore;
use chrono::Utc;
use rrouter_core::{
    ConfigExportToml, Fault, GatewayResult, ModelFlags, ModelPrice, ProviderConfig, RouteConfig,
};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

use crate::crypto::{hash_secret, SecretCipher};
use crate::provider_keys::{fingerprint_from_secret_ref, normalize_base_url};

impl GatewayStore {
    pub fn list_providers(&self) -> Vec<ProviderConfig> {
        let snap = self.snapshot();
        let mut items: Vec<_> = snap.providers.values().cloned().collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    pub fn upsert_provider(
        &self,
        provider: ProviderConfig,
        raw_secret: Option<&str>,
    ) -> GatewayResult<ProviderConfig> {
        self.upsert_provider_with_options(provider, raw_secret, false)
    }

    pub fn upsert_provider_with_options(
        &self,
        provider: ProviderConfig,
        raw_secret: Option<&str>,
        confirm_clear_keys: bool,
    ) -> GatewayResult<ProviderConfig> {
        let (provider, pid, new_url, json, now, new_key_entry) =
            self.prepare_upsert_provider(provider, raw_secret)?;
        self.worker.call(move |conn| {
            db_upsert_provider(
                conn,
                &pid,
                &new_url,
                &json,
                &now,
                new_key_entry,
                confirm_clear_keys,
            )
        })?;
        self.reload_snapshot()?;
        Ok(provider)
    }

    pub async fn upsert_provider_with_options_async(
        &self,
        provider: ProviderConfig,
        raw_secret: Option<&str>,
        confirm_clear_keys: bool,
    ) -> GatewayResult<ProviderConfig> {
        let (provider, pid, new_url, json, now, new_key_entry) =
            self.prepare_upsert_provider(provider, raw_secret)?;
        self.worker
            .call_async(move |conn| {
                db_upsert_provider(
                    conn,
                    &pid,
                    &new_url,
                    &json,
                    &now,
                    new_key_entry,
                    confirm_clear_keys,
                )
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(provider)
    }

    #[allow(clippy::type_complexity)]
    fn prepare_upsert_provider(
        &self,
        mut provider: ProviderConfig,
        raw_secret: Option<&str>,
    ) -> GatewayResult<(
        ProviderConfig,
        String,
        String,
        String,
        String,
        Option<(String, String, String)>,
    )> {
        if provider.id.trim().is_empty() {
            return Err(Fault::bad_request("provider id cannot be empty"));
        }
        rrouter_core::validate_provider_base_url(&provider.base_url, &self.allowed_base_url_hosts)?;

        let new_key_entry: Option<(String, String, String)> =
            if let Some(raw) = raw_secret.map(str::trim).filter(|s| !s.is_empty()) {
                let enc = self.cipher.encrypt(raw)?;
                Some((enc, hash_secret(raw), rrouter_core::mask_last4(raw)))
            } else if !provider.secret_ref.trim().is_empty() {
                let sref = provider.secret_ref.trim().to_string();
                self.cipher.validate_ref(&sref)?;
                let (h, l4) = fingerprint_from_secret_ref(&self.cipher, &sref);
                Some((sref, h, l4))
            } else {
                None
            };

        provider.secret_ref.clear();
        let json = serde_json::to_string(&provider).map_err(|e| {
            Fault::internal("serialize provider failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let pid = provider.id.clone();
        let new_url = provider.base_url.clone();
        Ok((provider, pid, new_url, json, now, new_key_entry))
    }

    pub fn delete_provider(&self, id: &str) -> GatewayResult<bool> {
        let pid = id.to_string();
        let changed = self.worker.call(move |conn| {
            conn.execute("DELETE FROM providers WHERE id = ?1", params![pid])
                .map_err(|e| {
                    Fault::internal("failed to delete provider").with_internal(e.to_string())
                })
        })?;
        self.reload_snapshot()?;
        Ok(changed > 0)
    }

    pub async fn delete_provider_async(&self, id: &str) -> GatewayResult<bool> {
        let pid = id.to_string();
        let changed = self
            .worker
            .call_async(move |conn| {
                conn.execute("DELETE FROM providers WHERE id = ?1", params![pid])
                    .map_err(|e| {
                        Fault::internal("failed to delete provider").with_internal(e.to_string())
                    })
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(changed > 0)
    }

    pub fn update_provider_models(
        &self,
        provider_id: &str,
        models: Vec<String>,
    ) -> GatewayResult<ProviderConfig> {
        let mut current = self
            .snapshot()
            .providers
            .get(provider_id)
            .cloned()
            .ok_or_else(|| Fault::not_found(format!("provider `{provider_id}` not found")))?;
        current.models = models;
        current.secret_ref.clear();
        let json = serde_json::to_string(&current).map_err(|e| {
            Fault::internal("serialize provider failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let pid = provider_id.to_string();
        self.worker.call(move |conn| {
            conn.execute(
                "UPDATE providers SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
                params![json, now, pid],
            )
            .map_err(|e| {
                Fault::internal("failed to update provider models").with_internal(e.to_string())
            })?;
            Ok(())
        })?;
        self.reload_snapshot()?;
        Ok(current)
    }

    pub async fn update_provider_models_async(
        &self,
        provider_id: &str,
        models: Vec<String>,
    ) -> GatewayResult<ProviderConfig> {
        let mut current = self
            .snapshot()
            .providers
            .get(provider_id)
            .cloned()
            .ok_or_else(|| Fault::not_found(format!("provider `{provider_id}` not found")))?;
        current.models = models;
        current.secret_ref.clear();
        let json = serde_json::to_string(&current).map_err(|e| {
            Fault::internal("serialize provider failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let pid = provider_id.to_string();
        self.worker
            .call_async(move |conn| {
                conn.execute(
                    "UPDATE providers SET config_json = ?1, updated_at = ?2 WHERE id = ?3",
                    params![json, now, pid],
                )
                .map_err(|e| {
                    Fault::internal("failed to update provider models").with_internal(e.to_string())
                })?;
                Ok(())
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(current)
    }

    pub fn list_routes(&self) -> Vec<RouteConfig> {
        let snap = self.snapshot();
        let mut items: Vec<_> = snap.routes.values().cloned().collect();
        items.sort_by(|a, b| a.name.cmp(&b.name));
        items
    }

    pub fn upsert_route(&self, route: RouteConfig) -> GatewayResult<RouteConfig> {
        let snap = self.snapshot();
        validate_route_against_providers(&route, &snap.providers)?;
        let json = serde_json::to_string(&route)
            .map_err(|e| Fault::internal("serialize route failed").with_internal(e.to_string()))?;
        let now = Utc::now().to_rfc3339();
        let rname = route.name.clone();
        self.worker.call(move |conn| {
            conn.execute(
                "INSERT INTO routes (name, config_json, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT(name) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                params![rname, json, now],
            )
            .map_err(|e| Fault::internal("failed to save route").with_internal(e.to_string()))?;
            Ok(())
        })?;
        self.reload_snapshot()?;
        Ok(route)
    }

    pub async fn upsert_route_async(&self, route: RouteConfig) -> GatewayResult<RouteConfig> {
        let snap = self.snapshot();
        validate_route_against_providers(&route, &snap.providers)?;
        let json = serde_json::to_string(&route)
            .map_err(|e| Fault::internal("serialize route failed").with_internal(e.to_string()))?;
        let now = Utc::now().to_rfc3339();
        let rname = route.name.clone();
        self.worker
            .call_async(move |conn| {
                conn.execute(
                    "INSERT INTO routes (name, config_json, updated_at) VALUES (?1, ?2, ?3)
                     ON CONFLICT(name) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                    params![rname, json, now],
                )
                .map_err(|e| Fault::internal("failed to save route").with_internal(e.to_string()))?;
                Ok(())
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(route)
    }

    pub fn delete_route(&self, name: &str) -> GatewayResult<bool> {
        let rname = name.to_string();
        let changed = self.worker.call(move |conn| {
            conn.execute("DELETE FROM routes WHERE name = ?1", params![rname])
                .map_err(|e| Fault::internal("failed to delete route").with_internal(e.to_string()))
        })?;
        self.reload_snapshot()?;
        Ok(changed > 0)
    }

    pub async fn delete_route_async(&self, name: &str) -> GatewayResult<bool> {
        let rname = name.to_string();
        let changed = self
            .worker
            .call_async(move |conn| {
                conn.execute("DELETE FROM routes WHERE name = ?1", params![rname])
                    .map_err(|e| {
                        Fault::internal("failed to delete route").with_internal(e.to_string())
                    })
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(changed > 0)
    }

    pub fn list_prices(&self) -> Vec<ModelPrice> {
        let snap = self.snapshot();
        let mut items: Vec<_> = snap.prices.values().cloned().collect();
        items.sort_by_key(|a| a.key());
        items
    }

    pub fn upsert_price(&self, price: ModelPrice) -> GatewayResult<ModelPrice> {
        let key = price.key();
        let json = serde_json::to_string(&price)
            .map_err(|e| Fault::internal("serialize price failed").with_internal(e.to_string()))?;
        let now = Utc::now().to_rfc3339();
        let pid = price.provider_id.clone();
        let mname = price.model.clone();
        self.worker.call(move |conn| {
            conn.execute(
                "INSERT INTO model_prices (key, provider_id, model, config_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                params![key, pid, mname, json, now],
            )
            .map_err(|e| Fault::internal("failed to save model price").with_internal(e.to_string()))?;
            Ok(())
        })?;
        self.reload_snapshot()?;
        Ok(price)
    }

    pub async fn upsert_price_async(&self, price: ModelPrice) -> GatewayResult<ModelPrice> {
        let key = price.key();
        let json = serde_json::to_string(&price)
            .map_err(|e| Fault::internal("serialize price failed").with_internal(e.to_string()))?;
        let now = Utc::now().to_rfc3339();
        let pid = price.provider_id.clone();
        let mname = price.model.clone();
        self.worker
            .call_async(move |conn| {
                conn.execute(
                    "INSERT INTO model_prices (key, provider_id, model, config_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                    params![key, pid, mname, json, now],
                )
                .map_err(|e| Fault::internal("failed to save model price").with_internal(e.to_string()))?;
                Ok(())
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(price)
    }

    pub fn delete_price(&self, key: &str) -> GatewayResult<bool> {
        let k = key.to_string();
        let changed = self.worker.call(move |conn| {
            conn.execute("DELETE FROM model_prices WHERE key = ?1", params![k])
                .map_err(|e| Fault::internal("failed to delete price").with_internal(e.to_string()))
        })?;
        self.reload_snapshot()?;
        Ok(changed > 0)
    }

    pub async fn delete_price_async(&self, key: &str) -> GatewayResult<bool> {
        let k = key.to_string();
        let changed = self
            .worker
            .call_async(move |conn| {
                conn.execute("DELETE FROM model_prices WHERE key = ?1", params![k])
                    .map_err(|e| {
                        Fault::internal("failed to delete price").with_internal(e.to_string())
                    })
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(changed > 0)
    }

    pub fn list_model_flags(&self) -> Vec<ModelFlags> {
        let snap = self.snapshot();
        let mut items: Vec<_> = snap.model_flags.values().cloned().collect();
        items.sort_by_key(|a| a.key());
        items
    }

    pub fn upsert_model_flags(&self, flags: ModelFlags) -> GatewayResult<ModelFlags> {
        let key = flags.key();
        let json = serde_json::to_string(&flags).map_err(|e| {
            Fault::internal("serialize model flags failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let pid = flags.provider_id.clone();
        let mname = flags.model.clone();
        self.worker.call(move |conn| {
            conn.execute(
                "INSERT INTO model_flags (key, provider_id, model, config_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                params![key, pid, mname, json, now],
            )
            .map_err(|e| Fault::internal("failed to save model flags").with_internal(e.to_string()))?;
            Ok(())
        })?;
        self.reload_snapshot()?;
        Ok(flags)
    }

    pub async fn upsert_model_flags_async(&self, flags: ModelFlags) -> GatewayResult<ModelFlags> {
        let key = flags.key();
        let json = serde_json::to_string(&flags).map_err(|e| {
            Fault::internal("serialize model flags failed").with_internal(e.to_string())
        })?;
        let now = Utc::now().to_rfc3339();
        let pid = flags.provider_id.clone();
        let mname = flags.model.clone();
        self.worker
            .call_async(move |conn| {
                conn.execute(
                    "INSERT INTO model_flags (key, provider_id, model, config_json, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                    params![key, pid, mname, json, now],
                )
                .map_err(|e| Fault::internal("failed to save model flags").with_internal(e.to_string()))?;
                Ok(())
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(flags)
    }

    pub fn delete_model_flags(&self, key: &str) -> GatewayResult<bool> {
        let k = key.to_string();
        let changed = self.worker.call(move |conn| {
            conn.execute("DELETE FROM model_flags WHERE key = ?1", params![k])
                .map_err(|e| {
                    Fault::internal("failed to delete model flags").with_internal(e.to_string())
                })
        })?;
        self.reload_snapshot()?;
        Ok(changed > 0)
    }

    pub async fn delete_model_flags_async(&self, key: &str) -> GatewayResult<bool> {
        let k = key.to_string();
        let changed = self
            .worker
            .call_async(move |conn| {
                conn.execute("DELETE FROM model_flags WHERE key = ?1", params![k])
                    .map_err(|e| {
                        Fault::internal("failed to delete model flags").with_internal(e.to_string())
                    })
            })
            .await?;
        self.reload_snapshot_async().await?;
        Ok(changed > 0)
    }

    pub fn export_toml(&self) -> GatewayResult<String> {
        let mut providers = self.list_providers();
        for p in &mut providers {
            p.secret_ref.clear();
        }
        let export = ConfigExportToml {
            providers,
            routes: self.list_routes(),
            prices: self.list_prices(),
            model_flags: self.list_model_flags(),
        };
        toml::to_string_pretty(&export)
            .map_err(|e| Fault::internal("failed to export TOML").with_internal(e.to_string()))
    }

    pub fn validate_config(&self) -> Vec<String> {
        let snap = self.snapshot();
        let mut problems = Vec::new();
        for p in snap.providers.values() {
            if p.id.trim().is_empty() {
                problems.push("provider with empty id".to_string());
                continue;
            }
            if let Err(e) =
                rrouter_core::validate_provider_base_url(&p.base_url, &self.allowed_base_url_hosts)
            {
                problems.push(format!("provider `{}`: {}", p.id, e.message));
            }
            if p.enabled {
                if !p.secret_ref.is_empty() {
                    if let Err(e) = self.cipher.resolve(&p.secret_ref) {
                        problems.push(format!("provider `{}`: {e}", p.id));
                    }
                }
                if let Some(keys) = snap.provider_keys.get(&p.id) {
                    for k in keys
                        .iter()
                        .filter(|k| k.status == rrouter_core::ProviderKeyStatus::Active)
                    {
                        if let Err(e) = self.cipher.resolve(&k.secret_ref) {
                            problems.push(format!("provider `{}` key `{}`: {e}", p.id, k.label));
                        }
                    }
                }
            }
        }
        for r in snap.routes.values() {
            if let Err(e) = validate_route_against_providers(r, &snap.providers) {
                problems.push(e.message);
            } else if r.enabled
                && r.targets.iter().all(|t| {
                    snap.providers
                        .get(&t.provider_id)
                        .is_none_or(|p| !p.enabled)
                })
            {
                problems.push(format!(
                    "route `{}`: all referenced providers are disabled",
                    r.name
                ));
            }
        }
        problems
    }

    fn parse_and_validate_import_toml(&self, toml_str: &str) -> GatewayResult<ConfigExportToml> {
        let parsed: ConfigExportToml = toml::from_str(toml_str)
            .map_err(|e| Fault::bad_request(format!("invalid TOML config: {e}")))?;
        let mut seen_providers = std::collections::HashSet::new();
        for p in &parsed.providers {
            if p.id.trim().is_empty() {
                return Err(Fault::bad_request("provider id cannot be empty"));
            }
            if !seen_providers.insert(p.id.as_str()) {
                return Err(Fault::bad_request(format!(
                    "duplicate provider id `{}` in TOML config",
                    p.id
                )));
            }
            rrouter_core::validate_provider_base_url(&p.base_url, &self.allowed_base_url_hosts)
                .map_err(|e| Fault::bad_request(format!("provider `{}`: {}", p.id, e.message)))?;
            if !p.secret_ref.is_empty() {
                self.cipher.validate_ref(&p.secret_ref).map_err(|e| {
                    Fault::bad_request(format!("provider `{}`: {}", p.id, e.message))
                })?;
            }
        }
        let mut effective_providers = self.snapshot().providers.clone();
        for p in &parsed.providers {
            effective_providers.insert(p.id.clone(), p.clone());
        }
        let mut seen_routes = std::collections::HashSet::new();
        for r in &parsed.routes {
            if r.name.trim().is_empty() {
                return Err(Fault::bad_request("route name cannot be empty"));
            }
            if !seen_routes.insert(r.name.as_str()) {
                return Err(Fault::bad_request(format!(
                    "duplicate route name `{}` in TOML config",
                    r.name
                )));
            }
            validate_route_against_providers(r, &effective_providers)?;
        }
        Ok(parsed)
    }

    pub fn import_toml(&self, toml_str: &str) -> GatewayResult<ConfigExportToml> {
        let parsed = self.parse_and_validate_import_toml(toml_str)?;
        let cipher = self.cipher.clone();
        let now = Utc::now().to_rfc3339();
        let parsed = self
            .worker
            .call(move |conn| db_import_toml(conn, parsed, &cipher, &now))?;
        self.reload_snapshot()?;
        Ok(parsed)
    }

    pub async fn import_toml_async(&self, toml_str: &str) -> GatewayResult<ConfigExportToml> {
        let parsed = self.parse_and_validate_import_toml(toml_str)?;
        let cipher = self.cipher.clone();
        let now = Utc::now().to_rfc3339();
        let parsed = self
            .worker
            .call_async(move |conn| db_import_toml(conn, parsed, &cipher, &now))
            .await?;
        self.reload_snapshot_async().await?;
        Ok(parsed)
    }
}

fn db_upsert_provider(
    conn: &mut Connection,
    pid: &str,
    new_url: &str,
    json: &str,
    now: &str,
    new_key_entry: Option<(String, String, String)>,
    confirm_clear_keys: bool,
) -> GatewayResult<()> {
    let tx = conn
        .transaction()
        .map_err(|e| Fault::internal("tx start failed").with_internal(e.to_string()))?;

    let existing_raw: Option<String> = tx
        .query_row(
            "SELECT config_json FROM providers WHERE id = ?1",
            params![pid],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;

    let existing_key_count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM provider_keys WHERE provider_id = ?1",
            params![pid],
            |r| r.get(0),
        )
        .map_err(|e| Fault::internal("db query failed").with_internal(e.to_string()))?;

    if let Some(raw_old) = existing_raw {
        if let Ok(old_cfg) = serde_json::from_str::<ProviderConfig>(&raw_old) {
            let url_changed = normalize_base_url(&old_cfg.base_url) != normalize_base_url(new_url);
            if url_changed && (existing_key_count > 0 || !old_cfg.secret_ref.is_empty()) {
                if new_key_entry.is_none() && !confirm_clear_keys {
                    return Err(Fault::bad_request(
                        "provider base_url changed: re-enter API keys or confirm clearing existing keys",
                    ));
                }
                tx.execute(
                    "DELETE FROM provider_keys WHERE provider_id = ?1",
                    params![pid],
                )
                .map_err(|e| {
                    Fault::internal("failed to clear provider keys on base_url change")
                        .with_internal(e.to_string())
                })?;
            }
        }
    }

    tx.execute(
        "INSERT INTO providers (id, config_json, updated_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
        params![pid, json, now],
    )
    .map_err(|e| Fault::internal("failed to save provider").with_internal(e.to_string()))?;

    if let Some((sref, shash, l4)) = new_key_entry {
        let key_id = uuid::Uuid::new_v4().to_string();
        let count_now: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM provider_keys WHERE provider_id = ?1",
                params![pid],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let label = format!("key-{}", count_now + 1);
        tx.execute(
            "INSERT OR IGNORE INTO provider_keys (
                id, provider_id, label, secret_ref, secret_hash, last4,
                priority, weight, rpm_limit, tpm_limit, quota_limit_usd,
                status, disable_reason, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 1, 0, 0, NULL, 'active', NULL, ?7, ?7)",
            params![key_id, pid, label, sref, shash, l4, now],
        )
        .map_err(|e| {
            Fault::internal("failed to store provider key").with_internal(e.to_string())
        })?;
    }

    tx.commit()
        .map_err(|e| Fault::internal("tx commit failed").with_internal(e.to_string()))?;
    Ok(())
}

fn db_import_toml(
    conn: &mut Connection,
    mut parsed: ConfigExportToml,
    cipher: &SecretCipher,
    now: &str,
) -> GatewayResult<ConfigExportToml> {
    let db = |e: rusqlite::Error| Fault::internal("import failed").with_internal(e.to_string());
    let ser =
        |e: serde_json::Error| Fault::internal("serialize failed").with_internal(e.to_string());
    let tx = conn.transaction().map_err(db)?;
    for p in &mut parsed.providers {
        let incoming_ref = std::mem::take(&mut p.secret_ref);
        let has_new_ref = !incoming_ref.trim().is_empty();

        let existing_raw: Option<String> = tx
            .query_row(
                "SELECT config_json FROM providers WHERE id = ?1",
                params![p.id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db)?;
        let existing_keys: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM provider_keys WHERE provider_id = ?1",
                params![p.id],
                |r| r.get(0),
            )
            .map_err(db)?;
        if let Some(raw_old) = existing_raw {
            if let Ok(old_cfg) = serde_json::from_str::<ProviderConfig>(&raw_old) {
                let url_changed =
                    normalize_base_url(&old_cfg.base_url) != normalize_base_url(&p.base_url);
                if url_changed && existing_keys > 0 {
                    if !has_new_ref {
                        return Err(Fault::bad_request(format!(
                            "provider `{}` base_url changed in TOML import while existing keys are stored; re-enter keys explicitly",
                            p.id
                        )));
                    }
                    tx.execute(
                        "DELETE FROM provider_keys WHERE provider_id = ?1",
                        params![p.id],
                    )
                    .map_err(db)?;
                }
            }
        }

        tx.execute(
            "INSERT INTO providers (id, config_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
            params![p.id, serde_json::to_string(&p).map_err(ser)?, now],
        )
        .map_err(db)?;

        if has_new_ref {
            let sref = incoming_ref.trim().to_string();
            let (shash, l4) = fingerprint_from_secret_ref(cipher, &sref);
            let kid = uuid::Uuid::new_v4().to_string();
            tx.execute(
                "INSERT OR IGNORE INTO provider_keys (
                    id, provider_id, label, secret_ref, secret_hash, last4,
                    priority, weight, rpm_limit, tpm_limit, quota_limit_usd,
                    status, disable_reason, created_at, updated_at
                 ) VALUES (?1, ?2, 'key-1', ?3, ?4, ?5, 0, 1, 0, 0, NULL, 'active', NULL, ?6, ?6)",
                params![kid, p.id, sref, shash, l4, now],
            )
            .map_err(db)?;
        }
    }
    for r in &parsed.routes {
        tx.execute(
            "INSERT INTO routes (name, config_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(name) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
            params![r.name, serde_json::to_string(r).map_err(ser)?, now],
        )
        .map_err(db)?;
    }
    for pr in &parsed.prices {
        tx.execute(
            "INSERT INTO model_prices (key, provider_id, model, config_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
            params![
                pr.key(),
                pr.provider_id,
                pr.model,
                serde_json::to_string(pr).map_err(ser)?,
                now
            ],
        )
        .map_err(db)?;
    }
    for fl in &parsed.model_flags {
        tx.execute(
            "INSERT INTO model_flags (key, provider_id, model, config_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
            params![
                fl.key(),
                fl.provider_id,
                fl.model,
                serde_json::to_string(fl).map_err(ser)?,
                now
            ],
        )
        .map_err(db)?;
    }
    tx.commit().map_err(db)?;
    Ok(parsed)
}

fn validate_route_against_providers(
    route: &RouteConfig,
    providers: &HashMap<String, ProviderConfig>,
) -> GatewayResult<()> {
    let name = route.name.trim();
    if name.is_empty() {
        return Err(Fault::bad_request("route name cannot be empty"));
    }
    if route.targets.is_empty() {
        return Err(Fault::bad_request(format!(
            "route `{name}` must have at least one target"
        )));
    }
    for (idx, t) in route.targets.iter().enumerate() {
        if t.provider_id.trim().is_empty() {
            return Err(Fault::bad_request(format!(
                "route `{name}` target[{idx}]: provider_id cannot be empty"
            )));
        }
        if t.model.trim().is_empty() {
            return Err(Fault::bad_request(format!(
                "route `{name}` target[{idx}] (provider `{}`): model cannot be empty",
                t.provider_id
            )));
        }
        let Some(prov) = providers.get(&t.provider_id) else {
            return Err(Fault::bad_request(format!(
                "route `{name}` target[{idx}]: referenced provider `{}` does not exist",
                t.provider_id
            )));
        };
        if !prov.models.is_empty() && !prov.models.iter().any(|m| m == &t.model) {
            return Err(Fault::bad_request(format!(
                "route `{name}` target[{idx}]: model `{}` is not listed on provider `{}`",
                t.model, t.provider_id
            )));
        }
    }
    if route.vision_adapter.enabled {
        if route.vision_adapter.vision_targets.is_empty() {
            return Err(Fault::bad_request(format!(
                "route `{name}`: vision_adapter is enabled but vision_targets is empty"
            )));
        }
        for (idx, t) in route.vision_adapter.vision_targets.iter().enumerate() {
            if t.provider_id.trim().is_empty() || t.model.trim().is_empty() {
                return Err(Fault::bad_request(format!(
                    "route `{name}` vision_target[{idx}]: provider_id and model cannot be empty"
                )));
            }
            let Some(prov) = providers.get(&t.provider_id) else {
                return Err(Fault::bad_request(format!(
                    "route `{name}` vision_target[{idx}]: referenced provider `{}` does not exist",
                    t.provider_id
                )));
            };
            if !prov.models.is_empty() && !prov.models.iter().any(|m| m == &t.model) {
                return Err(Fault::bad_request(format!(
                    "route `{name}` vision_target[{idx}]: model `{}` is not listed on provider `{}`",
                    t.model, t.provider_id
                )));
            }
        }
    }
    Ok(())
}
