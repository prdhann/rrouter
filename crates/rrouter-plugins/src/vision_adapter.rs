use async_trait::async_trait;
use chrono::Utc;
use rrouter_core::{
    ApiFormat, ChatRequest, ContentPart, CredentialSource, Fault, GatewayResult, ImageSource,
    Message, Plugin, ProviderContext, RequestLogEntry, RequestOutcome, Role, RouteConfig,
    RouteTarget, Usage, VisionMode,
};
use rrouter_store::GatewayStore;
use rrouter_upstream::UpstreamClient;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use tracing::warn;

use crate::budget::BudgetTracker;
use crate::key_runtime::{PickOutcome, ProviderKeyPoolManager};
use crate::pricing::{estimate_cost_usd, estimate_request_input_tokens, estimate_text_tokens};
use std::collections::HashSet;

const DEFAULT_DESCRIBE_PROMPT: &str =
    "Describe this image accurately and concisely, including visible text, UI elements, diagrams, numbers, and layout relevant to a software engineering assistant.";
const DEFAULT_OCR_PROMPT: &str =
    "Extract ALL visible text, code, error messages, labels, and numbers from this image verbatim. Preserve formatting and indentation as closely as possible.";

#[derive(Debug, Clone, Serialize)]
pub struct VisionPrivacyWarning {
    pub provider_id: String,
    pub model: String,
    pub message: String,
}

pub fn route_vision_warnings(
    store: &GatewayStore,
    route: &RouteConfig,
) -> Vec<VisionPrivacyWarning> {
    if !route.vision_adapter.enabled {
        return Vec::new();
    }
    let snap = store.snapshot();
    let mut warnings = Vec::new();
    for t in &route.vision_adapter.vision_targets {
        if snap.is_free_tier_privacy_risk(&t.provider_id, &t.model) {
            warnings.push(VisionPrivacyWarning {
                provider_id: t.provider_id.clone(),
                model: t.model.clone(),
                message: format!(
                    "Vision model {}/{} is marked as free-tier whose provider may use uploaded images for training.",
                    t.provider_id, t.model
                ),
            });
        }
    }
    warnings
}

pub struct VisionAdapterPlugin {
    store: Arc<GatewayStore>,
    upstream: UpstreamClient,
    credentials: Arc<dyn CredentialSource>,
    budget: Option<Arc<BudgetTracker>>,
    key_pools: Option<Arc<ProviderKeyPoolManager>>,
}

impl std::fmt::Debug for VisionAdapterPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VisionAdapterPlugin").finish()
    }
}

struct VisionCaller<'a> {
    route_name: &'a str,
    key_id: Option<&'a str>,
    key_name: Option<&'a str>,
    session_id: Option<&'a str>,
}

impl VisionAdapterPlugin {
    pub fn new(
        store: Arc<GatewayStore>,
        upstream: UpstreamClient,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            store,
            upstream,
            credentials,
            budget: None,
            key_pools: None,
        }
    }

    pub fn with_budget(
        store: Arc<GatewayStore>,
        upstream: UpstreamClient,
        credentials: Arc<dyn CredentialSource>,
        budget: Arc<BudgetTracker>,
    ) -> Self {
        Self {
            store,
            upstream,
            credentials,
            budget: Some(budget),
            key_pools: None,
        }
    }

    pub fn with_budget_and_pools(
        store: Arc<GatewayStore>,
        upstream: UpstreamClient,
        credentials: Arc<dyn CredentialSource>,
        budget: Arc<BudgetTracker>,
        key_pools: Arc<ProviderKeyPoolManager>,
    ) -> Self {
        Self {
            store,
            upstream,
            credentials,
            budget: Some(budget),
            key_pools: Some(key_pools),
        }
    }

    pub async fn adapt_if_needed(
        &self,
        route: Option<&RouteConfig>,
        target: &RouteTarget,
        req: &mut ChatRequest,
    ) -> GatewayResult<bool> {
        self.adapt_if_needed_with_caller(route, target, req, None)
            .await
    }

    async fn adapt_if_needed_with_caller(
        &self,
        route: Option<&RouteConfig>,
        target: &RouteTarget,
        req: &mut ChatRequest,
        caller: Option<VisionCaller<'_>>,
    ) -> GatewayResult<bool> {
        if !req.has_images() {
            return Ok(false);
        }

        let snap = self.store.snapshot();

        if snap.model_supports_vision(&target.provider_id, &target.model) {
            return Ok(false);
        }

        let Some(route_cfg) = route else {
            return Ok(false);
        };
        if !route_cfg.vision_adapter.enabled {
            return Ok(false);
        }
        if route_cfg.vision_adapter.vision_targets.is_empty() {
            return Err(Fault::bad_request(
                "vision adapter is enabled on this route, but no vision_targets are configured",
            ));
        }

        let mode = route_cfg.vision_adapter.mode;
        let mode_str = match mode {
            VisionMode::Describe => "describe",
            VisionMode::Ocr => "ocr",
        };
        let prompt = route_cfg
            .vision_adapter
            .custom_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(match mode {
                VisionMode::Describe => DEFAULT_DESCRIBE_PROMPT,
                VisionMode::Ocr => DEFAULT_OCR_PROMPT,
            });

        let cache_scope = route_cfg
            .vision_adapter
            .vision_targets
            .iter()
            .fold(prompt.to_string(), |acc, t| {
                format!("{acc}\n{}/{}", t.provider_id, t.model)
            });

        let mut adapted_any = false;
        for msg in &mut req.messages {
            let mut new_parts = Vec::with_capacity(msg.content.len());
            for part in std::mem::take(&mut msg.content) {
                match part {
                    ContentPart::Image { source, detail } => {
                        let text = self
                            .translate_image_with_cache(
                                route_cfg,
                                mode_str,
                                prompt,
                                &cache_scope,
                                &source,
                                detail.as_deref(),
                                caller.as_ref(),
                            )
                            .await?;
                        new_parts.push(ContentPart::Text {
                            text: format!(
                                "[Image translated by vision adapter ({mode_str})]\n{text}\n[/Image]"
                            ),
                        });
                        adapted_any = true;
                    }
                    ContentPart::ToolResult {
                        tool_call_id,
                        name,
                        mut content,
                        is_error,
                        images,
                    } if !images.is_empty() => {
                        for source in images {
                            let text = self
                                .translate_image_with_cache(
                                    route_cfg,
                                    mode_str,
                                    prompt,
                                    &cache_scope,
                                    &source,
                                    None,
                                    caller.as_ref(),
                                )
                                .await?;
                            let block = format!(
                                "[Image translated by vision adapter ({mode_str})]\n{text}\n[/Image]"
                            );
                            if content.trim().is_empty() {
                                content = block;
                            } else {
                                content.push_str("\n\n");
                                content.push_str(&block);
                            }
                            adapted_any = true;
                        }
                        new_parts.push(ContentPart::ToolResult {
                            tool_call_id,
                            name,
                            content,
                            is_error,
                            images: Vec::new(),
                        });
                    }
                    other => new_parts.push(other),
                }
            }
            msg.content = new_parts;
        }

        Ok(adapted_any)
    }

    #[allow(clippy::too_many_arguments)]
    async fn translate_image_with_cache(
        &self,
        route_cfg: &RouteConfig,
        mode_str: &str,
        prompt: &str,
        cache_scope: &str,
        source: &ImageSource,
        detail: Option<&str>,
        caller: Option<&VisionCaller<'_>>,
    ) -> GatewayResult<String> {
        let cache_key = compute_image_cache_key_with_detail(source, mode_str, cache_scope, detail);
        if let Some(cached) = self.store.get_vision_cache_async(&cache_key).await? {
            return Ok(cached);
        }
        let (desc, used_model) = self
            .call_vision_targets(
                &route_cfg.vision_adapter.vision_targets,
                source,
                detail,
                prompt,
                caller,
            )
            .await?;
        let _ = self
            .store
            .put_vision_cache_async(
                &cache_key,
                mode_str,
                &desc,
                &used_model,
                route_cfg.vision_adapter.cache_ttl_secs,
            )
            .await;
        Ok(desc)
    }

    async fn call_vision_targets(
        &self,
        targets: &[RouteTarget],
        source: &ImageSource,
        detail: Option<&str>,
        prompt: &str,
        caller: Option<&VisionCaller<'_>>,
    ) -> GatewayResult<(String, String)> {
        let snap = self.store.snapshot();
        let mut last_err: Option<Fault> = None;

        for (idx, vt) in targets.iter().enumerate() {
            let Some(provider) = snap.providers.get(&vt.provider_id) else {
                last_err = Some(Fault::internal(format!(
                    "vision target provider `{}` not found",
                    vt.provider_id
                )));
                continue;
            };
            if !provider.enabled {
                continue;
            }

            let max_key_switches = snap
                .provider_keys
                .get(&provider.id)
                .map(|v| v.len().clamp(1, 32))
                .unwrap_or(1);
            let mut tried_keys = HashSet::new();

            for _key_round in 0..max_key_switches {
                let (selected_key_id, selected_secret_ref) = if let Some(ref pools) = self.key_pools
                {
                    match pools.pick_key_for_model(&snap, provider, &vt.model, &tried_keys) {
                        PickOutcome::Keyless => (
                            None,
                            (!provider.secret_ref.trim().is_empty())
                                .then(|| provider.secret_ref.clone()),
                        ),
                        PickOutcome::Picked(pk) => {
                            tried_keys.insert(pk.key_id.clone());
                            (Some(pk.key_id), Some(pk.secret_ref))
                        }
                        PickOutcome::Exhausted => {
                            last_err = Some(Fault::provider_status(
                                http::StatusCode::TOO_MANY_REQUESTS,
                                format!(
                                    "all API keys for vision provider `{}` are unavailable",
                                    provider.id
                                ),
                            ));
                            break;
                        }
                    }
                } else {
                    (
                        None,
                        (!provider.secret_ref.trim().is_empty())
                            .then(|| provider.secret_ref.clone()),
                    )
                };

                let auth = match self
                    .credentials
                    .resolve_headers_with_ref(provider, selected_secret_ref.as_deref())
                    .await
                {
                    Ok(h) => h,
                    Err(e) => {
                        warn!("vision target `{}` credential error: {e}", vt.provider_id);
                        last_err = Some(e);
                        if selected_key_id.is_some() {
                            continue;
                        }
                        break;
                    }
                };

                let vision_req = ChatRequest {
                    model: vt.model.clone(),
                    system: vec![prompt.to_string()],
                    messages: vec![Message {
                        role: Role::User,
                        content: vec![
                            ContentPart::Text {
                                text: prompt.to_string(),
                            },
                            ContentPart::Image {
                                source: source.clone(),
                                detail: detail.map(str::to_string),
                            },
                        ],
                        name: None,
                    }],
                    stream: false,
                    ..ChatRequest::default()
                };

                match self.upstream.send_chat(provider, &vision_req, &auth).await {
                    Ok((resp, latency_ms)) if !resp.text.trim().is_empty() => {
                        let usage = resp.usage.or_else(|| {
                            Some(Usage::new(
                                estimate_request_input_tokens(&vision_req).max(1),
                                estimate_text_tokens(resp.text.len()),
                            ))
                        });
                        let cost = estimate_cost_usd(&snap, &vt.provider_id, &vt.model, usage);
                        let total_tokens = usage.map(|u| u.total_tokens()).unwrap_or(0);
                        if let (Some(ref pools), Some(ref kid)) =
                            (&self.key_pools, &selected_key_id)
                        {
                            if total_tokens > 0 {
                                pools.record_tokens(&provider.id, kid, total_tokens);
                            }
                        }
                        if let Some(ref budget) = self.budget {
                            budget.record_usage(
                                caller.and_then(|c| c.key_id),
                                selected_key_id.as_deref(),
                                total_tokens,
                                cost,
                            );
                        }
                        self.store.record_log(RequestLogEntry {
                            id: uuid::Uuid::new_v4().to_string(),
                            timestamp: Utc::now(),
                            key_id: caller.and_then(|c| c.key_id).map(str::to_string),
                            key_name: caller
                                .and_then(|c| c.key_name)
                                .unwrap_or("local-dev")
                                .to_string(),
                            client_format: ApiFormat::OpenAiChat,
                            endpoint: "/internal/vision_adapter".to_string(),
                            route: caller
                                .map(|c| c.route_name.to_string())
                                .unwrap_or_else(|| format!("{}/{}", vt.provider_id, vt.model)),
                            provider_id: vt.provider_id.clone(),
                            provider_key_id: selected_key_id,
                            model: vt.model.clone(),
                            status_code: 200,
                            outcome: if idx == 0 {
                                RequestOutcome::Ok
                            } else {
                                RequestOutcome::FallbackOk
                            },
                            attempts: (idx + 1) as u32,
                            latency_ms,
                            ttfb_ms: Some(latency_ms),
                            input_tokens: usage.map(|u| u.input_tokens),
                            output_tokens: usage.map(|u| u.output_tokens),
                            cached_input_tokens: usage.map(|u| u.cached_input_tokens),
                            cache_write_input_tokens: usage.map(|u| u.cache_write_input_tokens),
                            reasoning_tokens: usage.map(|u| u.reasoning_tokens),
                            estimated_cost_usd: cost,
                            vision_adapter_used: true,
                            session_id: caller.and_then(|c| c.session_id).map(str::to_string),
                            error_code: None,
                        });
                        return Ok((resp.text, format!("{}/{}", vt.provider_id, vt.model)));
                    }
                    Ok(_) => {
                        last_err = Some(Fault::provider_network(
                            "vision model returned an empty description",
                        ));
                        break;
                    }
                    Err(e) => {
                        let mut rotated_key = false;
                        if let (Some(ref pools), Some(ref kid)) =
                            (&self.key_pools, &selected_key_id)
                        {
                            if e.triggers_cooldown() {
                                pools.record_rate_limit_for_model(
                                    &provider.id,
                                    kid,
                                    &vt.model,
                                    e.retry_after,
                                );
                                rotated_key = true;
                            } else if e.is_provider_misconfigured() {
                                pools
                                    .record_auth_failure_for_model_async(
                                        &self.store,
                                        &provider.id,
                                        kid,
                                        &vt.model,
                                        e.status.as_u16(),
                                        &e.message,
                                    )
                                    .await;
                                rotated_key = true;
                            }
                        }
                        warn!(
                            "vision adapter target `{}/{}` failed: {e}",
                            vt.provider_id, vt.model
                        );
                        last_err = Some(e);
                        if rotated_key {
                            continue;
                        }
                        break;
                    }
                }
            }
        }

        let detail_msg = last_err
            .map(|e| e.message)
            .unwrap_or_else(|| "no enabled vision targets available".to_string());
        Err(Fault::new(
            rrouter_core::FaultKind::Provider,
            http::StatusCode::BAD_GATEWAY,
            "vision_adapter_failed",
            format!("vision adapter failed to process image across all targets: {detail_msg}"),
        ))
    }
}

#[async_trait]
impl Plugin for VisionAdapterPlugin {
    fn name(&self) -> &'static str {
        "vision_adapter"
    }

    async fn on_provider(&self, px: &mut ProviderContext) -> GatewayResult<()> {
        let snap = self.store.snapshot();
        let route_opt = px
            .route_name
            .as_deref()
            .and_then(|name| snap.routes.get(name))
            .cloned();
        let caller = VisionCaller {
            route_name: px.route_name.as_deref().unwrap_or(&px.target.model),
            key_id: px.client_key_id.as_deref(),
            key_name: px.client_key_name.as_deref(),
            session_id: px.session_id.as_deref(),
        };
        if self
            .adapt_if_needed_with_caller(
                route_opt.as_ref(),
                &px.target,
                &mut px.request,
                Some(caller),
            )
            .await?
        {
            px.vision_adapter_used = true;
        }
        Ok(())
    }
}

pub fn compute_image_cache_key(source: &ImageSource, mode: &str, prompt: &str) -> String {
    compute_image_cache_key_with_detail(source, mode, prompt, None)
}

pub fn compute_image_cache_key_with_detail(
    source: &ImageSource,
    mode: &str,
    prompt: &str,
    detail: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(mode.as_bytes());
    hasher.update(b":");
    hasher.update(prompt.as_bytes());
    hasher.update(b":");
    if let Some(d) = detail.map(str::trim).filter(|s| !s.is_empty()) {
        hasher.update(b"detail:");
        hasher.update(d.as_bytes());
        hasher.update(b":");
    }
    match source {
        ImageSource::Url { url } => {
            hasher.update(b"url:");
            hasher.update(url.as_bytes());
        }
        ImageSource::Base64 { media_type, data } => {
            hasher.update(b"b64:");
            hasher.update(media_type.as_bytes());
            hasher.update(b":");
            hasher.update(data.as_bytes());
        }
    }
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_key_differs_by_mode_and_image() {
        let img = ImageSource::Base64 {
            media_type: "image/png".into(),
            data: "AAAA".into(),
        };
        let k1 = compute_image_cache_key(&img, "describe", "p");
        let k2 = compute_image_cache_key(&img, "ocr", "p");
        assert_ne!(k1, k2);
    }
}
