use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::keypool::Rotation;
use crate::ApiFormat;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_db_path")]
    pub db_path: String,
    #[serde(default = "default_max_global_concurrency")]
    pub max_global_concurrency: usize,
    #[serde(default = "default_max_upload_concurrency")]
    pub max_upload_concurrency: usize,
    #[serde(default = "default_max_json_body_bytes")]
    pub max_json_body_bytes: usize,
    #[serde(default = "default_max_upload_bytes")]
    pub max_upload_bytes: usize,
    #[serde(default = "default_log_channel_capacity")]
    pub log_channel_capacity: usize,
    #[serde(default = "default_live_log_ring_size")]
    pub live_log_ring_size: usize,
    #[serde(default = "default_retention_days")]
    pub log_retention_days: i64,
    #[serde(default = "default_shutdown_timeout_secs")]
    pub shutdown_timeout_secs: u64,
    #[serde(default)]
    pub allow_unauthenticated_local: bool,
    #[serde(default)]
    pub insecure_dev: bool,
    #[serde(default)]
    pub responses_state_enabled: bool,
    #[serde(default = "default_responses_ttl_hours")]
    pub responses_state_ttl_hours: i64,

    #[serde(default)]
    pub health_check_interval_secs: u64,

    #[serde(default)]
    pub tool_compression_enabled: bool,
    #[serde(default = "default_tool_max_chars")]
    pub tool_compression_max_chars: usize,

    #[serde(default)]
    pub exact_cache_enabled: bool,
    #[serde(default = "default_exact_cache_ttl_secs")]
    pub exact_cache_ttl_secs: u64,
    #[serde(default = "default_exact_cache_max_entries")]
    pub exact_cache_max_entries: usize,

    #[serde(default)]
    pub metrics_public: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics_bearer_token: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otlp_endpoint: Option<String>,

    #[serde(default = "default_trusted_proxies")]
    pub trusted_proxies: Vec<String>,

    #[serde(
        default = "default_cookie_secure",
        skip_serializing_if = "Option::is_none"
    )]
    pub cookie_secure: Option<bool>,

    #[serde(default = "default_allowed_base_url_hosts")]
    pub allowed_base_url_hosts: Vec<String>,

    #[serde(default = "default_allowed_webhook_hosts")]
    pub allowed_webhook_hosts: Vec<String>,

    #[serde(default = "default_anthropic_max_tokens")]
    pub default_anthropic_max_tokens: u64,
}

fn default_bind() -> String {
    if let Ok(bind) = std::env::var("RROUTER_BIND") {
        let trimmed = bind.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(port) = std::env::var("PORT") {
        if !port.trim().is_empty() {
            return format!("0.0.0.0:{}", port.trim());
        }
    }
    "127.0.0.1:8080".to_string()
}

fn default_db_path() -> String {
    std::env::var("RROUTER_DB_PATH").unwrap_or_else(|_| "./data/rrouter.db".to_string())
}

fn default_max_global_concurrency() -> usize {
    256
}

fn default_max_upload_concurrency() -> usize {
    16
}

fn default_max_json_body_bytes() -> usize {
    16 * 1024 * 1024
}

fn default_max_upload_bytes() -> usize {
    100 * 1024 * 1024
}

fn default_log_channel_capacity() -> usize {
    4096
}

fn default_live_log_ring_size() -> usize {
    500
}

fn default_retention_days() -> i64 {
    90
}

fn default_shutdown_timeout_secs() -> u64 {
    30
}

fn default_responses_ttl_hours() -> i64 {
    24
}

fn default_tool_max_chars() -> usize {
    16_000
}

fn default_exact_cache_ttl_secs() -> u64 {
    300
}

fn default_exact_cache_max_entries() -> usize {
    512
}

fn default_trusted_proxies() -> Vec<String> {
    std::env::var("RROUTER_TRUSTED_PROXIES")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn default_cookie_secure() -> Option<bool> {
    std::env::var("RROUTER_COOKIE_SECURE").ok().and_then(|raw| {
        match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" => Some(true),
            "0" | "false" | "no" | "off" => Some(false),
            _ => None,
        }
    })
}

fn default_allowed_base_url_hosts() -> Vec<String> {
    std::env::var("RROUTER_ALLOWED_BASE_URL_HOSTS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn default_allowed_webhook_hosts() -> Vec<String> {
    std::env::var("RROUTER_ALLOWED_WEBHOOK_HOSTS")
        .ok()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn default_anthropic_max_tokens() -> u64 {
    std::env::var("RROUTER_DEFAULT_ANTHROPIC_MAX_TOKENS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(4096)
}

impl Default for BootConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            db_path: default_db_path(),
            max_global_concurrency: default_max_global_concurrency(),
            max_upload_concurrency: default_max_upload_concurrency(),
            max_json_body_bytes: default_max_json_body_bytes(),
            max_upload_bytes: default_max_upload_bytes(),
            log_channel_capacity: default_log_channel_capacity(),
            live_log_ring_size: default_live_log_ring_size(),
            log_retention_days: default_retention_days(),
            shutdown_timeout_secs: default_shutdown_timeout_secs(),
            allow_unauthenticated_local: false,
            insecure_dev: false,
            responses_state_enabled: false,
            responses_state_ttl_hours: default_responses_ttl_hours(),
            health_check_interval_secs: 0,
            tool_compression_enabled: false,
            tool_compression_max_chars: default_tool_max_chars(),
            exact_cache_enabled: false,
            exact_cache_ttl_secs: default_exact_cache_ttl_secs(),
            exact_cache_max_entries: default_exact_cache_max_entries(),
            metrics_public: false,
            metrics_bearer_token: None,
            otlp_endpoint: None,
            trusted_proxies: default_trusted_proxies(),
            cookie_secure: default_cookie_secure(),
            allowed_base_url_hosts: default_allowed_base_url_hosts(),
            allowed_webhook_hosts: default_allowed_webhook_hosts(),
            default_anthropic_max_tokens: default_anthropic_max_tokens(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VendorPreset {
    #[serde(rename = "openai", alias = "open_ai")]
    OpenAi,
    Anthropic,
    Gemini,
    #[serde(rename = "openrouter", alias = "open_router")]
    OpenRouter,
    Groq,
    #[serde(rename = "deepseek", alias = "deep_seek")]
    DeepSeek,
    Together,
    Xai,
    Ollama,
    #[serde(rename = "custom_openai", alias = "custom_open_ai")]
    CustomOpenAi,
}

impl VendorPreset {
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::OpenRouter => "https://openrouter.ai/api",
            Self::Groq => "https://api.groq.com/openai",
            Self::DeepSeek => "https://api.deepseek.com",
            Self::Together => "https://api.together.xyz",
            Self::Xai => "https://api.x.ai",
            Self::Ollama => "http://127.0.0.1:11434",
            Self::CustomOpenAi => "http://127.0.0.1:8000",
        }
    }

    pub fn default_format(self) -> ApiFormat {
        match self {
            Self::Anthropic => ApiFormat::Anthropic,
            Self::Gemini => ApiFormat::Gemini,
            _ => ApiFormat::OpenAiChat,
        }
    }

    pub fn default_auth_header(self) -> &'static str {
        match self {
            Self::Anthropic => "x-api-key",
            Self::Gemini => "x-goog-api-key",
            _ => "authorization",
        }
    }

    pub fn default_auth_prefix(self) -> &'static str {
        match self {
            Self::Anthropic | Self::Gemini => "",
            _ => "Bearer ",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeoutPolicy {
    #[serde(default = "default_connect_timeout_secs")]
    pub connect_timeout_secs: u64,
    #[serde(default = "default_first_chunk_timeout_secs")]
    pub first_chunk_timeout_secs: u64,
    #[serde(default = "default_idle_chunk_timeout_secs")]
    pub idle_chunk_timeout_secs: u64,

    #[serde(default = "default_keepalive_interval_secs")]
    pub keepalive_interval_secs: u64,
}

fn default_connect_timeout_secs() -> u64 {
    15
}
fn default_first_chunk_timeout_secs() -> u64 {
    200
}
fn default_idle_chunk_timeout_secs() -> u64 {
    360
}
fn default_keepalive_interval_secs() -> u64 {
    25
}

impl Default for TimeoutPolicy {
    fn default() -> Self {
        Self {
            connect_timeout_secs: default_connect_timeout_secs(),
            first_chunk_timeout_secs: default_first_chunk_timeout_secs(),
            idle_chunk_timeout_secs: default_idle_chunk_timeout_secs(),
            keepalive_interval_secs: default_keepalive_interval_secs(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKeyStatus {
    #[default]
    Active,
    Cooldown,
    Disabled,
}

impl ProviderKeyStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Cooldown => "cooldown",
            Self::Disabled => "disabled",
        }
    }

    pub fn from_db(raw: &str) -> Self {
        match raw {
            "cooldown" => Self::Cooldown,
            "disabled" => Self::Disabled,
            _ => Self::Active,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProviderKeyRecord {
    pub id: String,
    pub provider_id: String,
    pub label: String,
    #[serde(skip_serializing, default)]
    pub secret_ref: String,
    #[serde(skip_serializing, default)]
    pub secret_hash: String,
    pub last4: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub rpm_limit: u32,
    #[serde(default)]
    pub tpm_limit: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_limit_usd: Option<f64>,
    #[serde(default)]
    pub status: ProviderKeyStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disable_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl std::fmt::Debug for ProviderKeyRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderKeyRecord")
            .field("id", &self.id)
            .field("provider_id", &self.provider_id)
            .field("label", &self.label)
            .field("secret_ref", &"<redacted>")
            .field("last4", &self.last4)
            .field("priority", &self.priority)
            .field("weight", &self.weight)
            .field("status", &self.status)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub preset: VendorPreset,
    pub format: ApiFormat,
    pub base_url: String,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_ref: String,
    #[serde(default)]
    pub rotation: Rotation,
    #[serde(default)]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub auth_prefix: Option<String>,
    #[serde(default)]
    pub extra_headers: HashMap<String, String>,
    #[serde(default)]
    pub timeouts: TimeoutPolicy,
    #[serde(default = "default_true")]
    pub enabled: bool,

    #[serde(default)]
    pub free_tier_data_policy: bool,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_max_tokens: Option<u64>,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            preset: VendorPreset::OpenAi,
            format: ApiFormat::OpenAiChat,
            base_url: VendorPreset::OpenAi.default_base_url().to_string(),
            secret_ref: String::new(),
            rotation: Rotation::default(),
            auth_header: None,
            auth_prefix: None,
            extra_headers: HashMap::new(),
            timeouts: TimeoutPolicy::default(),
            enabled: true,
            free_tier_data_policy: false,
            models: Vec::new(),
            default_max_tokens: None,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickStrategy {
    #[default]
    Ordered,
    Cheapest,
    Fastest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteTarget {
    pub provider_id: String,
    pub model: String,
    #[serde(default = "default_weight")]
    pub weight: u32,

    #[serde(default = "default_tier")]
    pub tier: u8,
}

fn default_weight() -> u32 {
    1
}

fn default_tier() -> u8 {
    1
}

impl Default for RouteTarget {
    fn default() -> Self {
        Self {
            provider_id: String::new(),
            model: String::new(),
            weight: 1,
            tier: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisionMode {
    #[default]
    Describe,
    Ocr,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionAdapterConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub mode: VisionMode,

    #[serde(default)]
    pub vision_targets: Vec<RouteTarget>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_prompt: Option<String>,

    #[serde(default = "default_vision_cache_ttl")]
    pub cache_ttl_secs: u64,
}

fn default_vision_cache_ttl() -> u64 {
    3600
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteConfig {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub targets: Vec<RouteTarget>,
    #[serde(default)]
    pub pick: PickStrategy,

    #[serde(default = "default_tries")]
    pub tries: usize,

    #[serde(default = "default_retries")]
    pub retry_count: usize,
    #[serde(default = "default_retry_backoff_ms")]
    pub retry_backoff_ms: u64,

    #[serde(default)]
    pub hedge_delay_ms: Option<u64>,
    #[serde(default)]
    pub vision_adapter: VisionAdapterConfig,

    #[serde(default)]
    pub sticky_session: bool,
    #[serde(default = "default_sticky_ttl_secs")]
    pub sticky_ttl_secs: u64,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compress_tool_output: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exact_cache_ttl_secs: Option<u64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_tries() -> usize {
    3
}
fn default_retries() -> usize {
    1
}
fn default_retry_backoff_ms() -> u64 {
    400
}
fn default_sticky_ttl_secs() -> u64 {
    1800
}

impl Default for RouteConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            targets: Vec::new(),
            pick: PickStrategy::Ordered,
            tries: default_tries(),
            retry_count: default_retries(),
            retry_backoff_ms: default_retry_backoff_ms(),
            hedge_delay_ms: None,
            vision_adapter: VisionAdapterConfig::default(),
            sticky_session: false,
            sticky_ttl_secs: default_sticky_ttl_secs(),
            compress_tool_output: None,
            exact_cache_ttl_secs: None,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelPrice {
    pub provider_id: String,
    pub model: String,
    pub input_per_million: f64,
    pub output_per_million: f64,
    #[serde(default)]
    pub cached_input_per_million: f64,
    #[serde(default)]
    pub cache_write_per_million: f64,
    #[serde(default)]
    pub reasoning_per_million: f64,

    #[serde(default)]
    pub image_per_unit: f64,

    #[serde(default)]
    pub audio_per_million_chars: f64,

    #[serde(default)]
    pub audio_per_minute: f64,

    #[serde(default)]
    pub video_per_second: f64,
}

impl ModelPrice {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.model)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFlags {
    pub provider_id: String,
    pub model: String,
    #[serde(default)]
    pub supports_vision: bool,
    #[serde(default)]
    pub supports_tools: bool,
    #[serde(default)]
    pub supports_reasoning: bool,
    #[serde(default)]
    pub free_tier_data_policy: bool,
}

impl ModelFlags {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.model)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyProfile {
    pub key_id: String,
    pub name: String,

    #[serde(default)]
    pub allowed_routes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_route: Option<String>,

    #[serde(default)]
    pub rpm_limit: u32,

    #[serde(default)]
    pub tpm_limit: u64,

    #[serde(default)]
    pub max_concurrency: u32,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_budget_usd: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_budget_usd: Option<f64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daily_token_limit: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_token_limit: Option<u64>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,

    #[serde(default)]
    pub allowed_tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientKeyRecord {
    pub id: String,
    pub key_prefix: String,
    #[serde(skip_serializing)]
    pub key_hash: String,
    pub active: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<DateTime<Utc>>,
    pub profile: KeyProfile,
}

#[derive(Debug, Clone, Default)]
pub struct ConfigSnapshot {
    pub providers: HashMap<String, ProviderConfig>,
    pub provider_keys: HashMap<String, Vec<ProviderKeyRecord>>,
    pub routes: HashMap<String, RouteConfig>,
    pub prices: HashMap<String, ModelPrice>,
    pub model_flags: HashMap<String, ModelFlags>,
    pub keys_by_hash: HashMap<String, ClientKeyRecord>,
    pub active_key_count: usize,
    pub version: u64,
}

impl ConfigSnapshot {
    pub fn find_price(&self, provider_id: &str, model: &str) -> Option<&ModelPrice> {
        self.prices
            .get(&format!("{provider_id}/{model}"))
            .or_else(|| self.prices.get(&format!("*/{model}")))
    }

    pub fn model_supports_vision(&self, provider_id: &str, model: &str) -> bool {
        if let Some(flags) = self
            .model_flags
            .get(&format!("{provider_id}/{model}"))
            .or_else(|| self.model_flags.get(&format!("*/{model}")))
        {
            return flags.supports_vision;
        }
        false
    }

    pub fn is_free_tier_privacy_risk(&self, provider_id: &str, model: &str) -> bool {
        if let Some(flags) = self.model_flags.get(&format!("{provider_id}/{model}")) {
            if flags.free_tier_data_policy {
                return true;
            }
        }
        self.providers
            .get(provider_id)
            .map(|p| p.free_tier_data_policy)
            .unwrap_or(false)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigExportToml {
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    #[serde(default)]
    pub routes: Vec<RouteConfig>,
    #[serde(default)]
    pub prices: Vec<ModelPrice>,
    #[serde(default)]
    pub model_flags: Vec<ModelFlags>,
}

fn normalize_ip_addr(ip: std::net::IpAddr) -> std::net::IpAddr {
    match ip {
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return std::net::IpAddr::V4(v4);
            }
            let seg = v6.segments();
            // Well-known NAT64 prefix 64:ff9b::/96 (RFC 6052) embeds IPv4 in the low 32 bits.
            if seg[0] == 0x0064
                && seg[1] == 0xff9b
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0
            {
                let octets = v6.octets();
                return std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                ));
            }
            // SIIT IPv4-translated prefix ::ffff:0:0:0/96 (RFC 2765)
            if seg[0] == 0
                && seg[1] == 0
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0xffff
                && seg[5] == 0
            {
                let octets = v6.octets();
                return std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                ));
            }
            // Deprecated IPv4-compatible IPv6 ::a.b.c.d (excluding :: and ::1)
            if seg[0] == 0
                && seg[1] == 0
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0
                && !(seg[6] == 0 && (seg[7] == 0 || seg[7] == 1))
            {
                let octets = v6.octets();
                return std::net::IpAddr::V4(std::net::Ipv4Addr::new(
                    octets[12], octets[13], octets[14], octets[15],
                ));
            }
            std::net::IpAddr::V6(v6)
        }
        other => other,
    }
}

pub fn host_matches_allowlist(host: &str, allowed_hosts: &[String]) -> bool {
    let host_lc = host.to_ascii_lowercase();
    let parsed_ip = host_lc
        .parse::<std::net::IpAddr>()
        .ok()
        .map(normalize_ip_addr);

    for raw_entry in allowed_hosts {
        let entry = raw_entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            continue;
        }
        let entry_unbracketed = entry
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(&entry);

        if let Some((net_raw, prefix_raw)) = entry_unbracketed.split_once('/') {
            if let (Some(ip), Ok(net), Ok(prefix)) = (
                parsed_ip,
                net_raw
                    .trim()
                    .parse::<std::net::IpAddr>()
                    .map(normalize_ip_addr),
                prefix_raw.trim().parse::<u32>(),
            ) {
                let matched = match (ip, net) {
                    (std::net::IpAddr::V4(a), std::net::IpAddr::V4(b)) if prefix <= 32 => {
                        let mask = if prefix == 0 {
                            0u32
                        } else {
                            !0u32 << (32 - prefix)
                        };
                        (u32::from(a) & mask) == (u32::from(b) & mask)
                    }
                    (std::net::IpAddr::V6(a), std::net::IpAddr::V6(b)) if prefix <= 128 => {
                        let mask = if prefix == 0 {
                            0u128
                        } else {
                            !0u128 << (128 - prefix)
                        };
                        (u128::from(a) & mask) == (u128::from(b) & mask)
                    }
                    _ => false,
                };
                if matched {
                    return true;
                }
            }
            continue;
        }

        if let (Some(ip), Ok(allowed_ip)) = (
            parsed_ip,
            entry_unbracketed
                .parse::<std::net::IpAddr>()
                .map(normalize_ip_addr),
        ) {
            if ip == allowed_ip {
                return true;
            }
            continue;
        }

        if host_lc == entry_unbracketed {
            return true;
        }
    }
    false
}

pub fn is_blocked_ip(ip: std::net::IpAddr) -> Option<&'static str> {
    if let std::net::IpAddr::V6(v6) = ip {
        let seg = v6.segments();
        // RFC 8215 local-use NAT64 64:ff9b:1::/48
        if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0x0001 {
            return Some("local-use NAT64 IPv6 address");
        }
        // RFC 4380 Teredo tunneling 2001:0000::/32 (can encapsulate arbitrary private IPv4 targets)
        if seg[0] == 0x2001 && seg[1] == 0x0000 {
            return Some("Teredo tunneling IPv6 address");
        }
        // RFC 3056 6to4 2002::/16 carrying an embedded IPv4 in segments[1..3]
        if seg[0] == 0x2002 {
            let octets = v6.octets();
            let embedded = std::net::Ipv4Addr::new(octets[2], octets[3], octets[4], octets[5]);
            if let Some(reason) = is_blocked_ip(std::net::IpAddr::V4(embedded)) {
                return Some(reason);
            }
        }
    }
    match normalize_ip_addr(ip) {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            if v4.is_link_local() {
                Some("link-local / cloud metadata address")
            } else if v4.is_loopback() {
                Some("loopback address")
            } else if v4.is_private() {
                Some("private network address")
            } else if v4.is_unspecified() || o[0] == 0 {
                Some("unspecified address")
            } else if o[0] == 100 && (o[1] & 0b1100_0000) == 64 {
                Some("carrier-grade NAT / metadata address")
            } else if o[0] == 192 && o[1] == 0 && o[2] == 0 {
                Some("IETF protocol assignments / Oracle Cloud metadata address")
            } else if o[0] == 198 && (o[1] == 18 || o[1] == 19) {
                Some("benchmarking network address")
            } else if v4.is_multicast() || v4.is_broadcast() || o[0] >= 240 {
                Some("reserved/multicast address")
            } else {
                None
            }
        }
        std::net::IpAddr::V6(v6) => {
            let seg = v6.segments();
            let seg0 = seg[0];
            if (seg0 & 0xffc0) == 0xfe80 {
                Some("link-local IPv6 address")
            } else if v6.is_loopback() {
                Some("loopback IPv6 address")
            } else if (seg0 & 0xfe00) == 0xfc00 {
                Some("unique-local IPv6 address")
            } else if seg0 == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 {
                Some("discard-only IPv6 address")
            } else if v6.is_unspecified() || v6.is_multicast() {
                Some("unspecified/multicast IPv6 address")
            } else {
                None
            }
        }
    }
}

pub fn validate_resolved_ip(
    ip: std::net::IpAddr,
    allowed_hosts: &[String],
) -> Result<(), &'static str> {
    let normalized = normalize_ip_addr(ip);
    if host_matches_allowlist(&ip.to_string(), allowed_hosts)
        || host_matches_allowlist(&normalized.to_string(), allowed_hosts)
    {
        return Ok(());
    }
    if let Some(reason) = is_blocked_ip(ip) {
        return Err(reason);
    }
    Ok(())
}

fn extract_wildcard_dns_blocked_ip(host: &str) -> Option<(std::net::IpAddr, &'static str)> {
    if host == "localtest.me"
        || host.ends_with(".localtest.me")
        || host == "lvh.me"
        || host.ends_with(".lvh.me")
    {
        return Some((
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            "loopback wildcard DNS host",
        ));
    }
    for suffix in [".nip.io", ".sslip.io", ".xip.io"] {
        let Some(prefix) = host.strip_suffix(suffix) else {
            continue;
        };
        let labels: Vec<&str> = prefix.split('.').collect();
        // Dotted IPv4 in trailing 4 labels, e.g. 127.0.0.1.nip.io or foo.127.0.0.1.nip.io
        if labels.len() >= 4 {
            let tail4 = labels[labels.len() - 4..].join(".");
            if let Ok(v4) = tail4.parse::<std::net::Ipv4Addr>() {
                let ip = std::net::IpAddr::V4(v4);
                if let Some(reason) = is_blocked_ip(ip) {
                    return Some((ip, reason));
                }
            }
        }
        // Dash-separated IPv4 in last label, e.g. 127-0-0-1.sslip.io or app-10-0-0-1.nip.io
        if let Some(last) = labels.last() {
            let parts: Vec<&str> = last.split('-').collect();
            if parts.len() >= 4 {
                let tail4 = parts[parts.len() - 4..].join(".");
                if let Ok(v4) = tail4.parse::<std::net::Ipv4Addr>() {
                    let ip = std::net::IpAddr::V4(v4);
                    if let Some(reason) = is_blocked_ip(ip) {
                        return Some((ip, reason));
                    }
                }
            }
            // Hex-encoded 8-char IPv4 label, e.g. 7f000001.nip.io
            if last.len() == 8 && last.chars().all(|c| c.is_ascii_hexdigit()) {
                if let Ok(raw) = u32::from_str_radix(last, 16) {
                    let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::from(raw));
                    if let Some(reason) = is_blocked_ip(ip) {
                        return Some((ip, reason));
                    }
                }
            }
        }
    }
    None
}

pub fn validate_url_path_segment(raw: &str, label: &str) -> crate::GatewayResult<()> {
    if raw.is_empty() || raw.len() > 256 {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label}: must be 1..=256 characters"
        )));
    }
    if raw == "." || raw == ".." || raw.contains("..") {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: path traversal is not allowed"
        )));
    }
    if raw.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '?' | '#' | '&' | ':' | '%')
    }) {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: disallowed path/query characters"
        )));
    }
    Ok(())
}

pub fn validate_model_identifier(raw: &str, strict_path_segment: bool) -> crate::GatewayResult<()> {
    if strict_path_segment {
        return validate_url_path_segment(raw, "model");
    }
    if raw.is_empty() || raw.len() > 256 {
        return Err(crate::Fault::bad_request(
            "invalid model: must be 1..=256 characters",
        ));
    }
    if raw == "." || raw == ".." || raw.contains("..") {
        return Err(crate::Fault::bad_request(format!(
            "invalid model `{raw}`: path traversal is not allowed"
        )));
    }
    if raw
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '?' | '#' | '&' | '%'))
    {
        return Err(crate::Fault::bad_request(format!(
            "invalid model `{raw}`: disallowed URL characters"
        )));
    }
    Ok(())
}

pub fn percent_encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn validate_telegram_bot_token(raw: &str) -> crate::GatewayResult<()> {
    let trimmed = raw.trim();
    let valid = trimmed.split_once(':').is_some_and(|(id, secret)| {
        !id.is_empty()
            && id.bytes().all(|b| b.is_ascii_digit())
            && !secret.is_empty()
            && secret
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    });
    if !valid {
        return Err(crate::Fault::bad_request(
            "invalid telegram_bot_token: expected format <digits>:<alphanumeric_or_-_>",
        ));
    }
    Ok(())
}

pub fn validate_outbound_url(
    raw: &str,
    allowed_hosts: &[String],
    label: &str,
    allowlist_name: &str,
) -> crate::GatewayResult<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw || trimmed.chars().any(char::is_whitespace) {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: must be a well-formed URL without whitespace"
        )));
    }

    let parsed = url::Url::parse(trimmed).map_err(|_| {
        crate::Fault::bad_request(format!("invalid {label} `{raw}`: malformed URL"))
    })?;

    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: unsupported scheme `{scheme}` (must be https)"
        )));
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: embedded credentials are not allowed"
        )));
    }

    let parsed_host = parsed.host().ok_or_else(|| {
        crate::Fault::bad_request(format!("invalid {label} `{raw}`: missing host"))
    })?;

    let (canonical_host, literal_ip) = match parsed_host {
        url::Host::Ipv4(v4) => (v4.to_string(), Some(std::net::IpAddr::V4(v4))),
        url::Host::Ipv6(v6) => (v6.to_string(), Some(std::net::IpAddr::V6(v6))),
        url::Host::Domain(dom) => {
            let h = dom.trim_end_matches('.').to_ascii_lowercase();
            if h.is_empty() {
                return Err(crate::Fault::bad_request(format!(
                    "invalid {label} `{raw}`: empty host"
                )));
            }
            (h, None)
        }
    };

    if host_matches_allowlist(&canonical_host, allowed_hosts) {
        return Ok(());
    }

    if scheme != "https" {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: plaintext http:// is blocked unless host `{canonical_host}` is listed in {allowlist_name}"
        )));
    }

    if canonical_host == "localhost" || canonical_host.ends_with(".localhost") {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: loopback host `{canonical_host}` is blocked unless listed in {allowlist_name}"
        )));
    }

    if matches!(
        canonical_host.as_str(),
        "metadata" | "metadata.google.internal" | "metadata.goog" | "instance-data"
    ) {
        return Err(crate::Fault::bad_request(format!(
            "invalid {label} `{raw}`: metadata host `{canonical_host}` is blocked"
        )));
    }

    if let Some(ip) = literal_ip {
        if let Err(reason) = validate_resolved_ip(ip, allowed_hosts) {
            return Err(crate::Fault::bad_request(format!(
                "invalid {label} `{raw}`: {reason} `{canonical_host}` is blocked unless listed in {allowlist_name}"
            )));
        }
        return Ok(());
    }

    if let Some((ip, reason)) = extract_wildcard_dns_blocked_ip(&canonical_host) {
        if validate_resolved_ip(ip, allowed_hosts).is_err() {
            return Err(crate::Fault::bad_request(format!(
                "invalid {label} `{raw}`: {reason} via `{canonical_host}` (`{ip}`) is blocked unless listed in {allowlist_name}"
            )));
        }
    }

    // Best-effort DNS resolution check at config time: if DNS resolves locally/publicly to a
    // blocked IP (e.g. /etc/hosts or nip.io), reject immediately. Offline DNS failure is ignored
    // here because connect-time DNS resolution enforces the same check on every socket connect.
    if let Ok(addrs) = std::net::ToSocketAddrs::to_socket_addrs(&(canonical_host.as_str(), 443u16))
    {
        for addr in addrs {
            if let Err(reason) = validate_resolved_ip(addr.ip(), allowed_hosts) {
                return Err(crate::Fault::bad_request(format!(
                    "invalid {label} `{raw}`: host `{canonical_host}` resolves to {reason} `{}` (blocked unless listed in {allowlist_name})",
                    addr.ip()
                )));
            }
        }
    }

    Ok(())
}

pub fn validate_provider_base_url(raw: &str, allowed_hosts: &[String]) -> crate::GatewayResult<()> {
    validate_outbound_url(
        raw,
        allowed_hosts,
        "provider base_url",
        "allowed_base_url_hosts",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod ssrf_tests {
    use super::*;

    #[test]
    fn f26_blocks_obfuscated_ip_nat64_and_wildcard_dns_bypasses() {
        let blocked = [
            "https://2130706433/",
            "https://0x7f000001/",
            "https://0177.0.0.1/",
            "https://127.1/",
            "https://[::ffff:127.0.0.1]/",
            "https://[::ffff:169.254.169.254]/",
            "https://[64:ff9b::127.0.0.1]/",
            "https://[64:ff9b::7f00:1]/",
            "https://[64:ff9b::169.254.169.254]/",
            "https://[64:ff9b:1::1]/",
            "https://[2001:0000:4136:e378:8000:63bf:3fff:fdd2]/",
            "https://127.0.0.1.nip.io/",
            "https://169.254.169.254.nip.io/",
            "https://10-0-0-1.sslip.io/",
            "https://192.0.0.192/opc/v2/instance/",
            "https://[::ffff:192.0.0.192]/",
            "https://[64:ff9b::192.0.0.192]/",
        ];
        for raw in blocked {
            assert!(
                validate_provider_base_url(raw, &[]).is_err(),
                "SSRF URL `{raw}` must be blocked when not allowlisted"
            );
        }

        // Public HTTPS URL still allowed
        assert!(validate_provider_base_url("https://api.openai.com/v1", &[]).is_ok());

        // Explicit allowlist still allows local/internal hosts
        assert!(
            validate_provider_base_url("http://127.0.0.1:11434/v1", &["127.0.0.1".into()]).is_ok()
        );
        assert!(validate_provider_base_url("https://2130706433/", &["127.0.0.1".into()]).is_ok());
    }
}
