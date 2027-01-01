use chrono::{Duration as ChronoDuration, Utc};
use clap::{Parser, Subcommand};
use rrouter_core::{BootConfig, KeyProfile};
use rrouter_plugins::test_provider_key_connection;
use rrouter_server::{serve, AppState};
use rrouter_store::{BulkKeyAction, BulkKeyImportOptions, GatewayStore, SecretCipher};
use rrouter_upstream::UpstreamClient;
use std::io::Read;
use std::path::PathBuf;
use tracing::{error, info};

#[derive(Parser, Debug)]
#[command(
    name = "rrouter",
    version,
    about = "rrouter (Riel Router) — single-binary Rust AI Gateway"
)]
struct Cli {
    #[arg(short, long, env = "RROUTER_CONFIG")]
    config: Option<PathBuf>,

    #[arg(long, env = "RROUTER_BIND")]
    bind: Option<String>,

    #[arg(long, env = "RROUTER_DB_PATH")]
    db: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Serve {
        #[arg(long, env = "RROUTER_ALLOW_UNAUTH_LOCAL")]
        allow_unauthenticated_local: bool,
        #[arg(long)]
        insecure_dev: bool,
    },

    Check,

    Healthcheck {
        #[arg(long)]
        url: Option<String>,
        #[arg(long, default_value_t = 5)]
        timeout_secs: u64,
    },

    Key {
        #[command(subcommand)]
        action: KeyCommand,
    },

    ProviderKey {
        #[command(subcommand)]
        action: ProviderKeyCommand,
    },

    Export {
        #[arg(short, long)]
        out: Option<PathBuf>,
    },

    Import {
        file: PathBuf,
    },

    Backup {
        file: PathBuf,
    },

    Restore {
        file: PathBuf,
    },

    MigrateKdf {
        #[arg(long)]
        rollback: bool,
    },
}

#[derive(Subcommand, Debug)]
enum KeyCommand {
    Create {
        #[arg(long)]
        name: String,

        #[arg(long, default_value = "")]
        routes: String,
        #[arg(long)]
        default_route: Option<String>,
        #[arg(long, default_value_t = 0)]
        rpm: u32,
        #[arg(long, default_value_t = 0)]
        tpm: u64,
        #[arg(long, default_value_t = 0)]
        max_concurrency: u32,
        #[arg(long)]
        daily_budget_usd: Option<f64>,
        #[arg(long)]
        monthly_budget_usd: Option<f64>,
        #[arg(long)]
        daily_token_limit: Option<u64>,
        #[arg(long)]
        monthly_token_limit: Option<u64>,
        #[arg(long)]
        expires_in_days: Option<i64>,
    },

    BulkCreate {
        #[arg(long)]
        prefix: String,
        #[arg(long)]
        count: usize,
        #[arg(long, default_value = "")]
        routes: String,
        #[arg(long)]
        default_route: Option<String>,
        #[arg(long, default_value_t = 0)]
        rpm: u32,
        #[arg(long, default_value_t = 0)]
        tpm: u64,
        #[arg(long, default_value_t = 0)]
        max_concurrency: u32,
        #[arg(long)]
        daily_budget_usd: Option<f64>,
        #[arg(long)]
        monthly_budget_usd: Option<f64>,
        #[arg(long)]
        daily_token_limit: Option<u64>,
        #[arg(long)]
        monthly_token_limit: Option<u64>,
        #[arg(long)]
        expires_in_days: Option<i64>,
    },

    List,

    Revoke {
        id: String,
    },

    BulkRevoke {
        #[arg(required = true)]
        ids: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
enum ProviderKeyCommand {
    List {
        provider: String,
    },

    Preview {
        provider: String,
        #[arg(short, long)]
        file: Option<PathBuf>,
        #[arg(long)]
        input: Option<String>,
    },

    Import {
        provider: String,
        #[arg(short, long)]
        file: Option<PathBuf>,
        #[arg(long)]
        input: Option<String>,
        #[arg(long, default_value_t = 0)]
        priority: i32,
        #[arg(long, default_value_t = 1)]
        weight: u32,
        #[arg(long, default_value_t = 0)]
        rpm: u32,
        #[arg(long, default_value_t = 0)]
        tpm: u64,
        #[arg(long)]
        quota_usd: Option<f64>,
    },

    Enable {
        provider: String,
        #[arg(required = true)]
        ids: Vec<String>,
    },

    Disable {
        provider: String,
        #[arg(required = true)]
        ids: Vec<String>,
        #[arg(long)]
        reason: Option<String>,
    },

    Delete {
        provider: String,
        #[arg(required = true)]
        ids: Vec<String>,
    },

    Test {
        provider: String,
        #[arg(long)]
        key_id: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
}

fn read_bulk_source(file: Option<PathBuf>, input: Option<String>) -> Result<String, String> {
    if let Some(raw) = input {
        return Ok(raw);
    }
    if let Some(path) = file {
        return std::fs::read_to_string(&path)
            .map_err(|e| format!("failed to read `{}`: {e}", path.display()));
    }
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("failed to read stdin: {e}"))?;
    Ok(buf)
}

fn load_boot_config(cli: &Cli) -> Result<BootConfig, String> {
    let mut boot = if let Some(ref path) = cli.config {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read config `{}`: {e}", path.display()))?;
        toml::from_str::<BootConfig>(&raw)
            .map_err(|e| format!("invalid boot TOML `{}`: {e}", path.display()))?
    } else {
        BootConfig::default()
    };
    if let Some(ref bind) = cli.bind {
        boot.bind = bind.clone();
    }
    if let Some(ref db) = cli.db {
        boot.db_path = db.clone();
    }
    Ok(boot)
}

fn default_healthcheck_url_from_bind(bind: &str) -> String {
    let trimmed = bind.trim();
    if let Ok(addr) = trimmed.parse::<std::net::SocketAddr>() {
        let host = if addr.ip().is_unspecified() {
            if addr.is_ipv6() {
                "[::1]".to_string()
            } else {
                "127.0.0.1".to_string()
            }
        } else if addr.is_ipv6() {
            format!("[{}]", addr.ip())
        } else {
            addr.ip().to_string()
        };
        return format!("http://{host}:{}/healthz", addr.port());
    }
    if let Some((host, port)) = trimmed.rsplit_once(':') {
        let h = if host.is_empty() || host == "0.0.0.0" {
            "127.0.0.1"
        } else if host == "[::]" || host == "::" {
            "[::1]"
        } else {
            host
        };
        return format!("http://{h}:{port}/healthz");
    }
    "http://127.0.0.1:8080/healthz".to_string()
}

fn should_auto_migrate_kdf(cmd: &Command) -> bool {
    !matches!(
        cmd,
        Command::Check
            | Command::Export { .. }
            | Command::Backup { .. }
            | Command::Healthcheck { .. }
            | Command::MigrateKdf { rollback: true }
            | Command::Key {
                action: KeyCommand::List
            }
            | Command::ProviderKey {
                action: ProviderKeyCommand::List { .. }
                    | ProviderKeyCommand::Preview { .. }
                    | ProviderKeyCommand::Test { .. }
            }
    )
}

async fn run_healthcheck(url: &str, timeout_secs: u64) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs.max(1)))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("failed to build healthcheck HTTP client: {e}"))?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("healthcheck request to `{url}` failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!(
            "healthcheck `{url}` returned non-success HTTP {status}"
        ));
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("failed to read healthcheck response body: {e}"))?;
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
        if let Some(st) = json.get("status").and_then(|v| v.as_str()) {
            if st != "ok" {
                return Err(format!("healthcheck `{url}` reported status `{st}`"));
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rrouter=debug")),
        )
        .with_target(true)
        .init();

    let cli = Cli::parse();
    let mut boot = match load_boot_config(&cli) {
        Ok(b) => b,
        Err(e) => {
            error!("{e}");
            std::process::exit(1);
        }
    };

    if let Command::Healthcheck { url, timeout_secs } = cli.command {
        let target = url.unwrap_or_else(|| default_healthcheck_url_from_bind(&boot.bind));
        if let Err(e) = run_healthcheck(&target, timeout_secs).await {
            eprintln!("UNHEALTHY: {e}");
            std::process::exit(1);
        }
        return;
    }

    let cipher = SecretCipher::from_env();
    let auto_migrate_kdf = should_auto_migrate_kdf(&cli.command);
    let store = match GatewayStore::open_with_options(&boot, cipher, auto_migrate_kdf) {
        Ok(s) => s,
        Err(e) => {
            error!("failed to open store: {e}");
            std::process::exit(1);
        }
    };

    match cli.command {
        Command::Serve {
            allow_unauthenticated_local,
            insecure_dev,
        } => {
            if allow_unauthenticated_local {
                boot.allow_unauthenticated_local = true;
            }
            if insecure_dev {
                boot.insecure_dev = true;
            }
            let state = match AppState::new(boot, store, vec![]) {
                Ok(s) => s,
                Err(e) => {
                    error!("failed to initialize gateway state: {e}");
                    std::process::exit(1);
                }
            };
            if let Err(e) = serve(state).await {
                error!("gateway server error: {e}");
                std::process::exit(1);
            }
        }
        Command::Check => {
            let snap = store.snapshot();
            let mut problems = store.validate_config();
            if let Err(e) = rrouter_server::auth::enforce_public_bind_policy(&boot, &store) {
                problems.push(e.message);
            }
            if let Err(e) = rrouter_server::auth::enforce_admin_password_policy(&boot) {
                problems.push(e.message);
            }
            info!(
                bind = %boot.bind,
                db = %boot.db_path,
                providers = snap.providers.len(),
                routes = snap.routes.len(),
                active_keys = snap.active_key_count,
                encryption_enabled = store.cipher().is_enabled(),
                "rrouter check summary"
            );
            if problems.is_empty() {
                println!("OK: configuration, database, and secret references are valid.");
            } else {
                for p in &problems {
                    eprintln!("CHECK ISSUE: {p}");
                }
                std::process::exit(1);
            }
        }
        Command::Key { action } => match action {
            KeyCommand::Create {
                name,
                routes,
                default_route,
                rpm,
                tpm,
                max_concurrency,
                daily_budget_usd,
                monthly_budget_usd,
                daily_token_limit,
                monthly_token_limit,
                expires_in_days,
            } => {
                let allowed_routes: Vec<String> = routes
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                let expires_at =
                    expires_in_days.map(|d| Utc::now() + ChronoDuration::days(d.max(1)));
                match store.create_client_key(KeyProfile {
                    name,
                    allowed_routes,
                    default_route,
                    rpm_limit: rpm,
                    tpm_limit: tpm,
                    max_concurrency,
                    daily_budget_usd,
                    monthly_budget_usd,
                    daily_token_limit,
                    monthly_token_limit,
                    expires_at,
                    ..KeyProfile::default()
                }) {
                    Ok(created) => {
                        println!(
                            "Created client key (SAVE THIS NOW — it will not be shown again):"
                        );
                        println!("  ID:     {}", created.record.id);
                        println!("  Name:   {}", created.record.profile.name);
                        println!("  Prefix: {}", created.record.key_prefix);
                        println!("  Key:    {}", created.raw_key);
                    }
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            KeyCommand::BulkCreate {
                prefix,
                count,
                routes,
                default_route,
                rpm,
                tpm,
                max_concurrency,
                daily_budget_usd,
                monthly_budget_usd,
                daily_token_limit,
                monthly_token_limit,
                expires_in_days,
            } => {
                let allowed_routes: Vec<String> = routes
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                let expires_at =
                    expires_in_days.map(|d| Utc::now() + ChronoDuration::days(d.max(1)));
                let profiles: Vec<KeyProfile> = (1..=count)
                    .map(|i| KeyProfile {
                        name: format!("{prefix}-{i}"),
                        allowed_routes: allowed_routes.clone(),
                        default_route: default_route.clone(),
                        rpm_limit: rpm,
                        tpm_limit: tpm,
                        max_concurrency,
                        daily_budget_usd,
                        monthly_budget_usd,
                        daily_token_limit,
                        monthly_token_limit,
                        expires_at,
                        ..KeyProfile::default()
                    })
                    .collect();
                match store.bulk_create_client_keys(profiles) {
                    Ok(list) => {
                        println!(
                            "Created {} client key(s) (SAVE THESE NOW — shown ONCE):",
                            list.len()
                        );
                        for c in list {
                            println!(
                                "  {} | {} | {}",
                                c.record.id, c.record.profile.name, c.raw_key
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            KeyCommand::List => {
                let keys = store.list_client_keys();
                if keys.is_empty() {
                    println!("No client keys found.");
                } else {
                    for k in keys {
                        println!(
                            "{} | {} | {} | active={} | rpm={} | conc={} | routes={:?}",
                            k.id,
                            k.key_prefix,
                            k.profile.name,
                            k.active,
                            k.profile.rpm_limit,
                            k.profile.max_concurrency,
                            k.profile.allowed_routes
                        );
                    }
                }
            }
            KeyCommand::Revoke { id } => match store.revoke_client_key(&id) {
                Ok(true) => println!("Revoked key {id}."),
                Ok(false) => {
                    eprintln!("Key {id} not found or already revoked.");
                    std::process::exit(1);
                }
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            },
            KeyCommand::BulkRevoke { ids } => match store.bulk_revoke_client_keys(&ids) {
                Ok(n) => println!("Revoked {n} client key(s)."),
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            },
        },
        Command::ProviderKey { action } => match action {
            ProviderKeyCommand::List { provider } => {
                let keys = store.list_provider_keys(&provider);
                if keys.is_empty() {
                    println!("No keys configured for provider `{provider}`.");
                } else {
                    for k in keys {
                        println!(
                            "{} | {} | ****{} | status={} | prio={} | weight={} | rpm={} | tpm={} | reason={}",
                            k.id,
                            k.label,
                            k.last4,
                            k.status.as_str(),
                            k.priority,
                            k.weight,
                            k.rpm_limit,
                            k.tpm_limit,
                            k.disable_reason.as_deref().unwrap_or("-"),
                        );
                    }
                }
            }
            ProviderKeyCommand::Preview {
                provider,
                file,
                input,
            } => {
                let raw = match read_bulk_source(file, input) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                };
                match store.preview_bulk_provider_keys(&provider, &raw) {
                    Ok(prev) => {
                        println!(
                            "Preview for `{provider}`: {} valid ({} already exist), {} duplicate line(s): {:?}, {} invalid line(s): {:?}",
                            prev.valid.len(),
                            prev.existing_count,
                            prev.duplicate_lines.len(),
                            prev.duplicate_lines,
                            prev.invalid_lines.len(),
                            prev.invalid_lines,
                        );
                        for item in prev.valid {
                            println!(
                                "  {} | ****{} | exists={}",
                                item.label, item.last4, item.already_exists
                            );
                        }
                    }
                    Err(e) => {
                        eprintln!("Preview failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
            ProviderKeyCommand::Import {
                provider,
                file,
                input,
                priority,
                weight,
                rpm,
                tpm,
                quota_usd,
            } => {
                let raw = match read_bulk_source(file, input) {
                    Ok(s) => s,
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                };
                match store.import_bulk_provider_keys(
                    &provider,
                    &raw,
                    BulkKeyImportOptions {
                        priority,
                        weight: weight.max(1),
                        rpm_limit: rpm,
                        tpm_limit: tpm,
                        quota_limit_usd: quota_usd,
                    },
                ) {
                    Ok(res) => {
                        println!(
                            "Imported {} key(s) into `{provider}` (skipped_existing={}, duplicate_lines={:?}, invalid_lines={:?}).",
                            res.imported, res.skipped_existing, res.duplicate_lines, res.invalid_lines
                        );
                    }
                    Err(e) => {
                        eprintln!("Import failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
            ProviderKeyCommand::Enable { provider, ids } => {
                match store.bulk_provider_key_action(&provider, &ids, BulkKeyAction::Enable) {
                    Ok(n) => println!("Enabled {n} key(s) on `{provider}`."),
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            ProviderKeyCommand::Disable {
                provider,
                ids,
                reason,
            } => match store.bulk_provider_key_action(
                &provider,
                &ids,
                BulkKeyAction::Disable { reason },
            ) {
                Ok(n) => println!("Disabled {n} key(s) on `{provider}`."),
                Err(e) => {
                    eprintln!("Error: {e}");
                    std::process::exit(1);
                }
            },
            ProviderKeyCommand::Delete { provider, ids } => {
                match store.bulk_provider_key_action(&provider, &ids, BulkKeyAction::Delete) {
                    Ok(n) => println!("Deleted {n} key(s) on `{provider}`."),
                    Err(e) => {
                        eprintln!("Error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            ProviderKeyCommand::Test {
                provider,
                key_id,
                model,
            } => {
                let snap = store.snapshot();
                let Some(prov_cfg) = snap.providers.get(&provider).cloned() else {
                    eprintln!("Provider `{provider}` not found.");
                    std::process::exit(1);
                };
                let upstream =
                    match UpstreamClient::with_allowed_hosts(boot.allowed_base_url_hosts.clone()) {
                        Ok(u) => u,
                        Err(e) => {
                            eprintln!("Failed to initialize HTTP client: {e}");
                            std::process::exit(1);
                        }
                    };
                let keys: Vec<_> = store
                    .list_provider_keys(&provider)
                    .into_iter()
                    .filter(|k| key_id.as_ref().is_none_or(|id| id == &k.id))
                    .collect();
                if keys.is_empty() {
                    eprintln!("No matching keys found for `{provider}`.");
                    std::process::exit(1);
                }
                let mut all_ok = true;
                for k in &keys {
                    let r = test_provider_key_connection(
                        &store,
                        &upstream,
                        &prov_cfg,
                        k,
                        model.as_deref(),
                    )
                    .await;
                    all_ok &= r.ok;
                    println!(
                        "{} | {} | ****{} | ok={} | status={} | latency={}ms | err={}",
                        r.key_id,
                        r.label,
                        r.last4,
                        r.ok,
                        r.status_code,
                        r.latency_ms,
                        r.error.as_deref().unwrap_or("-"),
                    );
                }
                if !all_ok {
                    std::process::exit(1);
                }
            }
        },
        Command::Export { out } => match store.export_toml() {
            Ok(toml_str) => {
                if let Some(path) = out {
                    if let Err(e) = std::fs::write(&path, toml_str) {
                        eprintln!("Failed to write `{}`: {e}", path.display());
                        std::process::exit(1);
                    }
                    println!("Exported configuration to {}", path.display());
                } else {
                    print!("{toml_str}");
                }
            }
            Err(e) => {
                eprintln!("Export failed: {e}");
                std::process::exit(1);
            }
        },
        Command::Import { file } => match std::fs::read_to_string(&file) {
            Ok(raw) => match store.import_toml(&raw) {
                Ok(imported) => {
                    println!(
                        "Imported {} providers, {} routes, {} prices, {} model flags.",
                        imported.providers.len(),
                        imported.routes.len(),
                        imported.prices.len(),
                        imported.model_flags.len()
                    );
                }
                Err(e) => {
                    eprintln!("Import failed: {e}");
                    std::process::exit(1);
                }
            },
            Err(e) => {
                eprintln!("Failed to read `{}`: {e}", file.display());
                std::process::exit(1);
            }
        },
        Command::Backup { file } => match store.backup_to_file(&file) {
            Ok(()) => println!("Created SQLite hot backup at {}", file.display()),
            Err(e) => {
                eprintln!("Backup failed: {e}");
                std::process::exit(1);
            }
        },
        Command::Restore { file } => match store.restore_from_file(&file) {
            Ok(()) => println!(
                "Restored SQLite database from {} (snapshot_version={}).",
                file.display(),
                store.snapshot().version
            ),
            Err(e) => {
                eprintln!("Restore failed: {e}");
                std::process::exit(1);
            }
        },
        Command::Healthcheck { .. } => unreachable!("handled before opening SQLite store"),
        Command::MigrateKdf { rollback } => {
            let res = if rollback {
                store.rollback_secrets_to_legacy_sha256()
            } else {
                store.migrate_secrets_to_argon2()
            };
            match res {
                Ok(rep) => {
                    let dir = if rollback {
                        "legacy SHA-256 v1"
                    } else {
                        "Argon2id v2"
                    };
                    println!(
                        "Migrated {} provider key(s) and {} setting(s) to {dir}.",
                        rep.migrated_keys, rep.migrated_settings
                    );
                    if let Some(bkp) = rep.backup_path {
                        println!("Automatic pre-migration backup saved at {}", bkp.display());
                    }
                }
                Err(e) => {
                    eprintln!("KDF migration failed: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_one_shot_http(status_line: &'static str, body: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });
        format!("http://{addr}/healthz")
    }

    #[tokio::test]
    async fn f23_healthcheck_subcommand_verifies_http_200_and_rejects_failures() {
        let ok_url = spawn_one_shot_http("200 OK", r#"{"status":"ok"}"#).await;
        assert!(run_healthcheck(&ok_url, 2).await.is_ok());

        let err_url =
            spawn_one_shot_http("503 Service Unavailable", r#"{"status":"degraded"}"#).await;
        assert!(run_healthcheck(&err_url, 2).await.is_err());

        let bad_status_url = spawn_one_shot_http("200 OK", r#"{"status":"degraded"}"#).await;
        assert!(run_healthcheck(&bad_status_url, 2).await.is_err());

        // Verify Dockerfile and docker-compose.yml no longer rely on dash-incompatible /dev/tcp
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");
        let dockerfile = std::fs::read_to_string(root.join("Dockerfile")).unwrap();
        assert!(!dockerfile.contains("/dev/tcp"));
        assert!(dockerfile.contains("healthcheck"));

        let compose = std::fs::read_to_string(root.join("docker-compose.yml")).unwrap();
        assert!(!compose.contains("/dev/tcp"));
        assert!(compose.contains("healthcheck"));
    }

    #[test]
    fn f41_build_reproducibility_ci_and_dependabot_hygiene() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..");

        let toolchain = std::fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
        assert!(
            !toolchain.contains("\"stable\"")
                && !toolchain.contains("\"nightly\"")
                && !toolchain.contains("\"beta\""),
            "rust-toolchain.toml must pin an exact Rust version, got:\n{toolchain}"
        );

        let dockerfile = std::fs::read_to_string(root.join("Dockerfile")).unwrap();
        assert!(
            !dockerfile.contains("|| npm install"),
            "Dockerfile must not mask lockfile drift with `|| npm install`"
        );
        assert!(
            !dockerfile.contains("rust:1-slim-bookworm")
                && !dockerfile.contains("node:22-slim")
                && !dockerfile.contains("debian:bookworm-slim"),
            "Dockerfile must pin base image tags"
        );
        assert!(
            dockerfile.contains("cargo build") && dockerfile.contains("--locked"),
            "Dockerfile must run cargo build with --locked"
        );
        assert!(
            !dockerfile.contains("Cargo.lock*") && !dockerfile.contains("package-lock.json*"),
            "Dockerfile must require lockfiles instead of optional globs"
        );

        let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
        assert!(
            !ci.contains("|| npm"),
            "CI must not mask lockfile drift with npm install fallback"
        );
        assert!(ci.contains("--locked"), "CI must pass --locked to cargo");
        assert!(ci.contains("cargo audit"), "CI must run cargo audit");
        assert!(
            ci.contains("docker"),
            "CI must include a Docker build verification job"
        );
        assert!(
            ci.contains("lint") && ci.contains("test"),
            "CI must include UI lint and test steps"
        );

        let dependabot = std::fs::read_to_string(root.join(".github/dependabot.yml")).unwrap();
        for eco in ["cargo", "npm", "docker", "github-actions"] {
            assert!(
                dependabot.contains(eco),
                "dependabot.yml must monitor `{eco}` ecosystem"
            );
        }
    }

    #[test]
    fn carbon_f15_healthcheck_url_from_bind_and_readonly_cli_disables_auto_migrate() {
        assert_eq!(
            default_healthcheck_url_from_bind("0.0.0.0:9090"),
            "http://127.0.0.1:9090/healthz"
        );
        assert_eq!(
            default_healthcheck_url_from_bind("[::]:9091"),
            "http://[::1]:9091/healthz"
        );
        assert_eq!(
            default_healthcheck_url_from_bind("127.0.0.1:7777"),
            "http://127.0.0.1:7777/healthz"
        );

        assert!(!should_auto_migrate_kdf(&Command::Check));
        assert!(!should_auto_migrate_kdf(&Command::Export { out: None }));
        assert!(!should_auto_migrate_kdf(&Command::Key {
            action: KeyCommand::List
        }));
        assert!(should_auto_migrate_kdf(&Command::Serve {
            allow_unauthenticated_local: false,
            insecure_dev: false,
        }));
    }
}
