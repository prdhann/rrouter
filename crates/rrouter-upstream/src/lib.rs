use bytes::Bytes;
use futures_util::StreamExt;
use http::StatusCode;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use rrouter_core::{
    host_matches_allowlist, validate_provider_base_url, validate_resolved_ip, ApiFormat,
    AssembledResponse, ChatRequest, Fault, GatewayResult, ProviderConfig, StreamEvent,
    VendorPreset,
};
use rrouter_formats::{decode_chat_response, encode_chat_request, make_stream_decoder};
use serde_json::Value;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

pub const MAX_UPSTREAM_JSON_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_UPSTREAM_ERROR_BYTES: usize = 1024 * 1024;

async fn read_body_bounded(
    resp: reqwest::Response,
    max_bytes: usize,
    timeout: Duration,
    label: &str,
) -> GatewayResult<Bytes> {
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            return Err(Fault::provider_network(format!(
                "{label} exceeded maximum size limit ({cl} > {max_bytes} bytes)"
            )));
        }
    }
    tokio::time::timeout(timeout, async move {
        let mut out = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| {
                Fault::provider_network(format!("{label} read error")).with_internal(e.to_string())
            })?;
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(Fault::provider_network(format!(
                    "{label} exceeded maximum size limit ({max_bytes} bytes)"
                )));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(Bytes::from(out))
    })
    .await
    .map_err(|_| Fault::provider_timeout(format!("{label} timeout")))?
}

pub type EventStream = Pin<Box<dyn futures_util::Stream<Item = GatewayResult<StreamEvent>> + Send>>;

pub type ByteStream =
    Pin<Box<dyn futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send>>;

pub struct BinaryResponse {
    pub status: StatusCode,
    pub content_type: String,
    pub stream: ByteStream,
}

impl std::fmt::Debug for BinaryResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BinaryResponse")
            .field("status", &self.status)
            .field("content_type", &self.content_type)
            .finish()
    }
}

#[derive(Debug)]
pub struct JsonUpstreamResponse {
    pub status: StatusCode,
    pub body: Value,
    pub latency_ms: u64,
}

/// Connect-time DNS resolver that validates every resolved IP address against SSRF rules
/// (including IPv4-mapped IPv6 and NAT64 `64:ff9b::/96`) before hyper opens a TCP socket.
#[derive(Clone, Debug)]
pub struct SsrfSafeResolver {
    allowed_hosts: Arc<Vec<String>>,
}

impl SsrfSafeResolver {
    pub fn new(allowed_hosts: Arc<Vec<String>>) -> Self {
        Self { allowed_hosts }
    }

    /// Filter and validate a list of resolved socket addresses for `host`.
    pub fn validate_addrs(
        host: &str,
        addrs: Vec<SocketAddr>,
        allowed_hosts: &[String],
    ) -> Result<Vec<SocketAddr>, std::io::Error> {
        let canonical = host.trim_end_matches('.').to_ascii_lowercase();
        if host_matches_allowlist(&canonical, allowed_hosts) {
            return Ok(addrs);
        }
        if canonical == "localhost"
            || canonical.ends_with(".localhost")
            || matches!(
                canonical.as_str(),
                "metadata" | "metadata.google.internal" | "metadata.goog" | "instance-data"
            )
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("SSRF blocked: host `{canonical}` is not allowlisted"),
            ));
        }
        for addr in &addrs {
            if let Err(reason) = validate_resolved_ip(addr.ip(), allowed_hosts) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "SSRF blocked: host `{canonical}` resolved to {reason} `{}`",
                        addr.ip()
                    ),
                ));
            }
        }
        Ok(addrs)
    }
}

impl Resolve for SsrfSafeResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        let allowed_hosts = Arc::clone(&self.allowed_hosts);
        Box::pin(async move {
            let canonical = host.trim_end_matches('.').to_ascii_lowercase();
            let host_allowed = host_matches_allowlist(&canonical, &allowed_hosts);
            if !host_allowed
                && (canonical == "localhost"
                    || canonical.ends_with(".localhost")
                    || matches!(
                        canonical.as_str(),
                        "metadata" | "metadata.google.internal" | "metadata.goog" | "instance-data"
                    ))
            {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("SSRF blocked: host `{canonical}` is not allowlisted"),
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }

            let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();

            let checked = Self::validate_addrs(&host, resolved, &allowed_hosts)
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            let addrs: Addrs = Box::new(checked.into_iter());
            Ok(addrs)
        })
    }
}

#[derive(Clone, Debug)]
pub struct UpstreamClient {
    http: reqwest::Client,
    allowed_hosts: Arc<Vec<String>>,
}

impl UpstreamClient {
    pub fn new() -> GatewayResult<Self> {
        Self::with_allowed_hosts(Vec::new())
    }

    pub fn build_ssrf_safe_client(allowed_hosts: Vec<String>) -> GatewayResult<reqwest::Client> {
        let resolver = Arc::new(SsrfSafeResolver::new(Arc::new(allowed_hosts)));
        reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(resolver)
            .redirect(reqwest::redirect::Policy::none())
            .pool_idle_timeout(Duration::from_secs(90))
            .pool_max_idle_per_host(32)
            .tcp_keepalive(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|e| {
                Fault::internal("failed to build HTTP client").with_internal(e.to_string())
            })
    }

    pub fn with_allowed_hosts(allowed_hosts: Vec<String>) -> GatewayResult<Self> {
        let http = Self::build_ssrf_safe_client(allowed_hosts.clone())?;
        Ok(Self {
            http,
            allowed_hosts: Arc::new(allowed_hosts),
        })
    }

    pub fn allowed_hosts(&self) -> &[String] {
        &self.allowed_hosts
    }

    pub fn validate_url(&self, raw_url: &str) -> GatewayResult<()> {
        validate_provider_base_url(raw_url, &self.allowed_hosts)
    }

    pub fn inner(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn chat_url(provider: &ProviderConfig, model: &str, stream: bool) -> String {
        let base = provider.base_url.trim_end_matches('/');
        match provider.format {
            ApiFormat::OpenAiChat => {
                if base.ends_with("/v1") {
                    format!("{base}/chat/completions")
                } else {
                    format!("{base}/v1/chat/completions")
                }
            }
            ApiFormat::Anthropic => {
                if base.ends_with("/v1") {
                    format!("{base}/messages")
                } else {
                    format!("{base}/v1/messages")
                }
            }
            ApiFormat::OpenAiResponses => {
                if base.ends_with("/v1") {
                    format!("{base}/responses")
                } else {
                    format!("{base}/v1/responses")
                }
            }
            ApiFormat::Gemini => {
                let action = if stream {
                    "streamGenerateContent?alt=sse"
                } else {
                    "generateContent"
                };
                let encoded_model = rrouter_core::percent_encode_path_segment(model);
                if base.ends_with("/v1beta") {
                    format!("{base}/models/{encoded_model}:{action}")
                } else {
                    format!("{base}/v1beta/models/{encoded_model}:{action}")
                }
            }
        }
    }

    pub fn media_url(provider: &ProviderConfig, path: &str) -> String {
        let base = provider.base_url.trim_end_matches('/');
        let clean = path.trim_start_matches('/');
        if base.ends_with("/v1") && clean.starts_with("v1/") {
            format!("{}/{}", base, clean.trim_start_matches("v1/"))
        } else {
            format!("{base}/{clean}")
        }
    }

    fn build_headers(
        provider: &ProviderConfig,
        auth_headers: &HashMap<String, String>,
        is_json: bool,
    ) -> GatewayResult<HeaderMap> {
        let mut map = HeaderMap::new();
        if is_json {
            map.insert(
                reqwest::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
        }
        if provider.format == ApiFormat::Anthropic || provider.preset == VendorPreset::Anthropic {
            map.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static("2023-06-01"),
            );
        }
        for (k, v) in &provider.extra_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                map.insert(name, val);
            }
        }
        for (k, v) in auth_headers {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(v),
            ) {
                map.insert(name, val);
            }
        }
        Ok(map)
    }

    pub async fn send_chat(
        &self,
        provider: &ProviderConfig,
        req: &ChatRequest,
        auth_headers: &HashMap<String, String>,
    ) -> GatewayResult<(AssembledResponse, u64)> {
        let mut non_stream = req.clone();
        non_stream.stream = false;
        if provider.format == ApiFormat::Gemini {
            rrouter_core::validate_url_path_segment(&non_stream.model, "gemini model")?;
        }
        let payload = encode_chat_request(provider.format, &non_stream)?;
        let url = Self::chat_url(provider, &non_stream.model, false);
        self.validate_url(&url)?;
        let headers = Self::build_headers(provider, auth_headers, true)?;
        let first_timeout = Duration::from_secs(provider.timeouts.first_chunk_timeout_secs.max(1));

        let start = Instant::now();
        let resp = tokio::time::timeout(
            first_timeout,
            self.http.post(&url).headers(headers).json(&payload).send(),
        )
        .await
        .map_err(|_| Fault::provider_timeout("upstream first-response timeout"))?
        .map_err(|e| {
            Fault::provider_network("upstream connection failed").with_internal(e.to_string())
        })?;

        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let retry_after = parse_retry_after(resp.headers());
        let bytes = read_body_bounded(
            resp,
            MAX_UPSTREAM_JSON_BYTES,
            Duration::from_secs(provider.timeouts.idle_chunk_timeout_secs.max(1)),
            "upstream body read",
        )
        .await?;

        if !status.is_success() {
            return Err(map_upstream_error(status, &bytes, retry_after));
        }

        let assembled = decode_chat_response(provider.format, &bytes)?;
        Ok((assembled, start.elapsed().as_millis() as u64))
    }

    pub async fn send_chat_stream(
        &self,
        provider: &ProviderConfig,
        req: &ChatRequest,
        auth_headers: &HashMap<String, String>,
    ) -> GatewayResult<(EventStream, u64)> {
        let mut stream_req = req.clone();
        stream_req.stream = true;
        if provider.format == ApiFormat::Gemini {
            rrouter_core::validate_url_path_segment(&stream_req.model, "gemini model")?;
        }
        let payload = encode_chat_request(provider.format, &stream_req)?;
        let url = Self::chat_url(provider, &stream_req.model, true);
        self.validate_url(&url)?;
        let headers = Self::build_headers(provider, auth_headers, true)?;

        let first_timeout = Duration::from_secs(provider.timeouts.first_chunk_timeout_secs.max(1));
        let idle_timeout = Duration::from_secs(provider.timeouts.idle_chunk_timeout_secs.max(1));
        let keepalive_every = Duration::from_secs(provider.timeouts.keepalive_interval_secs.max(5));

        let start = Instant::now();
        let resp = tokio::time::timeout(
            first_timeout,
            self.http.post(&url).headers(headers).json(&payload).send(),
        )
        .await
        .map_err(|_| Fault::provider_timeout("upstream first-chunk timeout"))?
        .map_err(|e| {
            Fault::provider_network("upstream connection failed").with_internal(e.to_string())
        })?;

        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let retry_after = parse_retry_after(resp.headers());

        if !status.is_success() {
            let body = read_body_bounded(
                resp,
                MAX_UPSTREAM_ERROR_BYTES,
                Duration::from_secs(10),
                "upstream error body",
            )
            .await
            .unwrap_or_default();
            return Err(map_upstream_error(status, &body, retry_after));
        }

        let header_ttfb_ms = start.elapsed().as_millis() as u64;
        let format = provider.format;
        let (tx, rx) = mpsc::channel::<GatewayResult<StreamEvent>>(64);

        tokio::spawn(async move {
            let mut byte_stream = resp.bytes_stream();
            let mut decoder = make_stream_decoder(format);
            let mut got_first_chunk = false;
            let mut seen_content = false;
            let mut idle_since = Instant::now();

            loop {
                let current_limit = if got_first_chunk {
                    idle_timeout
                } else {
                    first_timeout
                };
                let remaining = current_limit.saturating_sub(idle_since.elapsed());
                if remaining.is_zero() {
                    let mut f = Fault::provider_timeout(if got_first_chunk {
                        "upstream stream idle timeout"
                    } else {
                        "upstream first-chunk timeout"
                    });
                    if seen_content {
                        f = f.with_midstream();
                    }
                    let _ = tx.send(Err(f)).await;
                    return;
                }

                let wait_step = remaining.min(keepalive_every);
                tokio::select! {
                    biased;
                    _ = tx.closed() => {

                        return;
                    }
                    next_chunk = tokio::time::timeout(wait_step, byte_stream.next()) => {
                        match next_chunk {
                            Ok(Some(Ok(chunk))) => {
                                got_first_chunk = true;
                                idle_since = Instant::now();
                                let events = decoder.decode_chunk(&chunk);
                                for ev in events {
                                    if ev.is_content_event() {
                                        seen_content = true;
                                    }
                                    if tx.send(Ok(ev)).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            Ok(Some(Err(e))) => {
                                let mut f = Fault::provider_network("upstream stream interrupted")
                                    .with_internal(e.to_string());
                                if seen_content {
                                    f = f.with_midstream();
                                }
                                let _ = tx.send(Err(f)).await;
                                return;
                            }
                            Ok(None) => {
                                for ev in decoder.finish() {
                                    if tx.send(Ok(ev)).await.is_err() {
                                        return;
                                    }
                                }
                                return;
                            }
                            Err(_) => {

                                if seen_content
                                    && tx
                                        .send(Ok(StreamEvent::KeepAlive {
                                            comment: "keepalive".into(),
                                        }))
                                        .await
                                        .is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        });

        Ok((Box::pin(ReceiverStream::new(rx)), header_ttfb_ms))
    }

    pub async fn send_json(
        &self,
        provider: &ProviderConfig,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        auth_headers: &HashMap<String, String>,
    ) -> GatewayResult<JsonUpstreamResponse> {
        let url = Self::media_url(provider, path);
        self.validate_url(&url)?;
        let headers = Self::build_headers(provider, auth_headers, body.is_some())?;
        let timeout = Duration::from_secs(provider.timeouts.first_chunk_timeout_secs.max(30));

        let start = Instant::now();
        let mut req = self.http.request(method, &url).headers(headers);
        if let Some(b) = body {
            req = req.json(b);
        }
        let resp = tokio::time::timeout(timeout, req.send())
            .await
            .map_err(|_| Fault::provider_timeout("upstream media request timeout"))?
            .map_err(|e| {
                Fault::provider_network("upstream media connection failed")
                    .with_internal(e.to_string())
            })?;

        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let retry_after = parse_retry_after(resp.headers());
        let bytes = read_body_bounded(
            resp,
            MAX_UPSTREAM_JSON_BYTES,
            Duration::from_secs(provider.timeouts.idle_chunk_timeout_secs.max(1)),
            "upstream media read",
        )
        .await?;

        if !status.is_success() {
            return Err(map_upstream_error(status, &bytes, retry_after));
        }

        let val: Value = serde_json::from_slice(&bytes)
            .map_err(|e| Fault::provider_network(format!("invalid upstream JSON: {e}")))?;

        Ok(JsonUpstreamResponse {
            status,
            body: val,
            latency_ms: start.elapsed().as_millis() as u64,
        })
    }

    pub async fn send_binary_stream(
        &self,
        provider: &ProviderConfig,
        method: reqwest::Method,
        path: &str,
        body: Option<&Value>,
        auth_headers: &HashMap<String, String>,
    ) -> GatewayResult<BinaryResponse> {
        const MAX_MEDIA_REDIRECTS: usize = 5;

        let mut current_url = Self::media_url(provider, path);
        self.validate_url(&current_url)?;
        let initial_headers = Self::build_headers(provider, auth_headers, body.is_some())?;
        let timeout = Duration::from_secs(provider.timeouts.first_chunk_timeout_secs.max(30));

        let mut current_method = method;
        let mut current_body = body;
        let mut is_redirect_hop = false;

        let resp = {
            let mut hop = 0usize;
            loop {
                let mut req = self.http.request(current_method.clone(), &current_url);
                if !is_redirect_hop {
                    req = req.headers(initial_headers.clone());
                } else {
                    // Redirect hops MUST NOT carry authorization, x-api-key, x-goog-api-key,
                    // cookie, or custom provider credentials to the redirect target.
                    let mut clean_headers = HeaderMap::new();
                    if current_body.is_some() {
                        clean_headers.insert(
                            reqwest::header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        );
                    }
                    req = req.headers(clean_headers);
                }
                if let Some(b) = current_body {
                    req = req.json(b);
                }

                let resp = tokio::time::timeout(timeout, req.send())
                    .await
                    .map_err(|_| Fault::provider_timeout("upstream binary stream timeout"))?
                    .map_err(|e| {
                        Fault::provider_network("upstream binary connection failed")
                            .with_internal(e.to_string())
                    })?;

                let status_u16 = resp.status().as_u16();
                let is_redirect = matches!(status_u16, 301 | 302 | 303 | 307 | 308);
                if is_redirect {
                    if let Some(loc_val) = resp
                        .headers()
                        .get(reqwest::header::LOCATION)
                        .and_then(|v| v.to_str().ok())
                    {
                        if hop >= MAX_MEDIA_REDIRECTS {
                            return Err(Fault::provider_network(
                                "too many redirects while downloading media",
                            ));
                        }
                        let base = url::Url::parse(&current_url).map_err(|_| {
                            Fault::provider_network("invalid base URL during media redirect")
                        })?;
                        let next = base.join(loc_val.trim()).map_err(|_| {
                            Fault::provider_network("invalid redirect Location header")
                        })?;
                        self.validate_url(next.as_str())?;
                        current_url = next.to_string();
                        if matches!(status_u16, 301..=303) {
                            current_method = reqwest::Method::GET;
                            current_body = None;
                        }
                        is_redirect_hop = true;
                        hop += 1;
                        continue;
                    }
                }
                break resp;
            }
        };

        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let retry_after = parse_retry_after(resp.headers());
        if !status.is_success() {
            let bytes = read_body_bounded(
                resp,
                MAX_UPSTREAM_ERROR_BYTES,
                Duration::from_secs(10),
                "upstream binary error body",
            )
            .await
            .unwrap_or_default();
            return Err(map_upstream_error(status, &bytes, retry_after));
        }

        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();

        let stream: ByteStream = Box::pin(resp.bytes_stream().map(|res| {
            res.map_err(|e| std::io::Error::new(std::io::ErrorKind::BrokenPipe, e.to_string()))
        }));

        Ok(BinaryResponse {
            status,
            content_type,
            stream,
        })
    }

    pub async fn send_raw_stream_post(
        &self,
        provider: &ProviderConfig,
        path: &str,
        content_type: &str,
        body_stream: ByteStream,
        auth_headers: &HashMap<String, String>,
    ) -> GatewayResult<JsonUpstreamResponse> {
        let url = Self::media_url(provider, path);
        self.validate_url(&url)?;
        let mut headers = Self::build_headers(provider, auth_headers, false)?;
        if let Ok(ct) = HeaderValue::from_str(content_type) {
            headers.insert(reqwest::header::CONTENT_TYPE, ct);
        }
        let timeout = Duration::from_secs(provider.timeouts.idle_chunk_timeout_secs.max(60));
        let start = Instant::now();
        let req_body = reqwest::Body::wrap_stream(body_stream);

        let resp = tokio::time::timeout(
            timeout,
            self.http.post(&url).headers(headers).body(req_body).send(),
        )
        .await
        .map_err(|_| Fault::provider_timeout("upstream upload timeout"))?
        .map_err(|e| {
            Fault::provider_network("upstream upload failed").with_internal(e.to_string())
        })?;

        let status =
            StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        let retry_after = parse_retry_after(resp.headers());
        let bytes = read_body_bounded(
            resp,
            MAX_UPSTREAM_JSON_BYTES,
            Duration::from_secs(provider.timeouts.idle_chunk_timeout_secs.max(1)),
            "upstream upload response read",
        )
        .await?;

        if !status.is_success() {
            return Err(map_upstream_error(status, &bytes, retry_after));
        }

        let val: Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));

        Ok(JsonUpstreamResponse {
            status,
            body: val,
            latency_ms: start.elapsed().as_millis() as u64,
        })
    }
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get("retry-after")?.to_str().ok()?.trim();
    if let Ok(secs) = raw.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(600)));
    }
    None
}

fn map_upstream_error(status: StatusCode, body: &[u8], retry_after: Option<Duration>) -> Fault {
    let extracted_msg = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message").or(Some(e)))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or_else(|| v.get("message").and_then(Value::as_str).map(str::to_string))
        })
        .unwrap_or_else(|| format!("upstream provider returned HTTP {}", status.as_u16()));

    let safe_msg = if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
        "upstream provider authentication failed".to_string()
    } else {
        extracted_msg.chars().take(400).collect()
    };

    Fault::provider_status(status, safe_msg)
        .with_retry_after(retry_after)
        .with_internal(String::from_utf8_lossy(&body[..body.len().min(512)]).into_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use rrouter_core::TimeoutPolicy;

    #[test]
    fn chat_urls_avoid_duplicate_v1() {
        let mk = |base: &str, fmt: ApiFormat| ProviderConfig {
            id: "p".into(),
            name: "p".into(),
            preset: VendorPreset::OpenAi,
            format: fmt,
            base_url: base.into(),
            timeouts: TimeoutPolicy::default(),
            ..ProviderConfig::default()
        };
        assert_eq!(
            UpstreamClient::chat_url(
                &mk("https://api.openai.com", ApiFormat::OpenAiChat),
                "gpt-4o",
                false
            ),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            UpstreamClient::chat_url(
                &mk("https://api.openai.com/v1", ApiFormat::OpenAiChat),
                "gpt-4o",
                false
            ),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            UpstreamClient::chat_url(
                &mk("https://api.anthropic.com", ApiFormat::Anthropic),
                "claude",
                true
            ),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            UpstreamClient::chat_url(&mk("https://generativelanguage.googleapis.com", ApiFormat::Gemini), "gemini-2.5-flash", true),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn f26_connect_time_resolver_blocks_private_ipv4_mapped_and_nat64() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

        let blocked_ips: Vec<IpAddr> = vec![
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            IpAddr::V4(Ipv4Addr::new(100, 100, 100, 200)),
            "::ffff:127.0.0.1".parse().unwrap(),
            "::ffff:169.254.169.254".parse().unwrap(),
            "64:ff9b::127.0.0.1".parse().unwrap(),
            "64:ff9b::7f00:1".parse().unwrap(),
            "64:ff9b::169.254.169.254".parse().unwrap(),
            "64:ff9b:1::1".parse().unwrap(),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ];

        for ip in blocked_ips {
            let addrs = vec![SocketAddr::new(ip, 443)];
            let res = SsrfSafeResolver::validate_addrs("rebind.example.com", addrs, &[]);
            assert!(
                res.is_err(),
                "connect-time DNS validation must reject resolved IP `{ip}`"
            );
        }

        // Public IPv4 and NAT64-wrapped public IPv4 pass
        let public = vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 443),
            SocketAddr::new("64:ff9b::93.184.216.34".parse().unwrap(), 443),
        ];
        assert!(SsrfSafeResolver::validate_addrs("api.openai.com", public, &[]).is_ok());

        // Explicit allowlist overrides block for both hostname and IP/CIDR
        let loop_addr = vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 11434)];
        assert!(SsrfSafeResolver::validate_addrs(
            "ollama.internal",
            loop_addr.clone(),
            &["ollama.internal".into()]
        )
        .is_ok());
        assert!(SsrfSafeResolver::validate_addrs(
            "ollama.internal",
            loop_addr,
            &["127.0.0.0/8".into()]
        )
        .is_ok());
    }
}
