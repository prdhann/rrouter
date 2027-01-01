use async_trait::async_trait;
use rrouter_core::{ChatRequest, ClientContext, ConfigSnapshot, ContentPart, Fault, Plugin, Usage};
use rrouter_store::GatewayStore;
use std::sync::Arc;

pub fn estimate_cost_usd(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    usage: Option<Usage>,
) -> Option<f64> {
    let u = usage?;
    if u.is_empty() {
        return None;
    }
    let price = snapshot.find_price(provider_id, model)?;
    let normal_input = u
        .input_tokens
        .saturating_sub(u.cached_input_tokens)
        .saturating_sub(u.cache_write_input_tokens);
    let normal_output = u.output_tokens.saturating_sub(u.reasoning_tokens);

    let input_cost = (normal_input as f64) * price.input_per_million / 1_000_000.0;
    let cached_cost = (u.cached_input_tokens as f64)
        * if price.cached_input_per_million > 0.0 {
            price.cached_input_per_million
        } else {
            price.input_per_million
        }
        / 1_000_000.0;
    let cache_write_cost = (u.cache_write_input_tokens as f64)
        * if price.cache_write_per_million > 0.0 {
            price.cache_write_per_million
        } else {
            price.input_per_million
        }
        / 1_000_000.0;
    let output_cost = (normal_output as f64) * price.output_per_million / 1_000_000.0;
    let reasoning_cost = (u.reasoning_tokens as f64)
        * if price.reasoning_per_million > 0.0 {
            price.reasoning_per_million
        } else {
            price.output_per_million
        }
        / 1_000_000.0;

    Some(input_cost + cached_cost + cache_write_cost + output_cost + reasoning_cost)
}

pub fn estimate_image_cost_usd(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    image_count: u32,
) -> Option<f64> {
    let price = snapshot.find_price(provider_id, model)?;
    if price.image_per_unit <= 0.0 {
        return None;
    }
    Some((image_count.max(1) as f64) * price.image_per_unit)
}

pub fn estimate_speech_cost_usd(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    char_count: usize,
) -> Option<f64> {
    let price = snapshot.find_price(provider_id, model)?;
    if price.audio_per_million_chars <= 0.0 {
        return None;
    }
    Some((char_count as f64) * price.audio_per_million_chars / 1_000_000.0)
}

pub fn estimate_transcription_cost_usd(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    duration_secs: Option<f64>,
) -> Option<f64> {
    estimate_transcription_cost_usd_with_bytes(snapshot, provider_id, model, duration_secs, None)
}

pub fn estimate_transcription_cost_usd_with_bytes(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    duration_secs: Option<f64>,
    upload_bytes: Option<usize>,
) -> Option<f64> {
    let price = snapshot.find_price(provider_id, model)?;
    if price.audio_per_minute <= 0.0 {
        return None;
    }
    let secs = duration_secs
        .filter(|&s| s > 0.0)
        .unwrap_or_else(|| {
            upload_bytes
                .map(|b| (b as f64 / 16_000.0).max(1.0))
                .unwrap_or(1.0)
        })
        .max(1.0);
    Some((secs / 60.0) * price.audio_per_minute)
}

pub fn estimate_video_cost_usd(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    duration_secs: Option<f64>,
) -> Option<f64> {
    let price = snapshot.find_price(provider_id, model)?;
    if price.video_per_second <= 0.0 {
        return None;
    }
    let secs = duration_secs.unwrap_or(1.0).max(1.0);
    Some(secs * price.video_per_second)
}

pub fn estimate_text_tokens(chars: usize) -> u64 {
    if chars == 0 {
        0
    } else {
        ((chars / 4) as u64).max(1)
    }
}

pub fn estimate_request_input_tokens(req: &ChatRequest) -> u64 {
    let mut total_chars: usize = req.system.iter().map(|s| s.len()).sum();
    for m in &req.messages {
        for p in &m.content {
            match p {
                ContentPart::Text { text } | ContentPart::Reasoning { text, .. } => {
                    total_chars = total_chars.saturating_add(text.len());
                }
                ContentPart::ToolCall {
                    name, arguments, ..
                } => {
                    total_chars = total_chars
                        .saturating_add(name.len())
                        .saturating_add(arguments.len());
                }
                ContentPart::ToolResult { content, .. } => {
                    total_chars = total_chars.saturating_add(content.len());
                }
                ContentPart::Image { .. }
                | ContentPart::Audio { .. }
                | ContentPart::File { .. } => {
                    total_chars = total_chars.saturating_add(1024);
                }
                ContentPart::Native { value, .. } => {
                    total_chars = total_chars.saturating_add(value.to_string().len());
                }
            }
        }
    }
    estimate_text_tokens(total_chars)
}

pub fn estimate_hedge_lost_cost_usd(
    snapshot: &ConfigSnapshot,
    provider_id: &str,
    model: &str,
    req: &ChatRequest,
) -> (u64, Option<f64>) {
    let est_input_tokens = estimate_request_input_tokens(req);
    let cost = snapshot.find_price(provider_id, model).and_then(|pr| {
        if pr.input_per_million > 0.0 && est_input_tokens > 0 {
            Some((est_input_tokens as f64) * pr.input_per_million / 1_000_000.0)
        } else {
            None
        }
    });
    (est_input_tokens, cost)
}

#[derive(Debug, Clone)]
pub struct PricingPlugin {
    store: Arc<GatewayStore>,
}

impl PricingPlugin {
    pub fn new(store: Arc<GatewayStore>) -> Self {
        Self { store }
    }

    pub fn compute(&self, provider_id: &str, model: &str, usage: Option<Usage>) -> Option<f64> {
        let snap = self.store.snapshot();
        estimate_cost_usd(&snap, provider_id, model, usage)
    }
}

#[async_trait]
impl Plugin for PricingPlugin {
    fn name(&self) -> &'static str {
        "pricing"
    }

    async fn on_client_end(&self, _cx: &ClientContext, _result: &Result<(), Fault>) {}
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rrouter_core::ModelPrice;
    use std::collections::HashMap;

    #[test]
    fn calculates_cost_with_cached_and_reasoning_tokens() {
        let mut prices = HashMap::new();
        prices.insert(
            "openai/gpt-4o".to_string(),
            ModelPrice {
                provider_id: "openai".into(),
                model: "gpt-4o".into(),
                input_per_million: 2.5,
                output_per_million: 10.0,
                cached_input_per_million: 1.25,
                reasoning_per_million: 10.0,
                ..ModelPrice::default()
            },
        );
        let snap = ConfigSnapshot {
            prices,
            ..ConfigSnapshot::default()
        };
        let u = Usage {
            input_tokens: 1_000_000,
            output_tokens: 500_000,
            cached_input_tokens: 400_000,
            cache_write_input_tokens: 0,
            reasoning_tokens: 100_000,
        };
        let cost = estimate_cost_usd(&snap, "openai", "gpt-4o", Some(u)).unwrap();

        assert!((cost - 7.0).abs() < 1e-9);
    }

    #[test]
    fn f06_anthropic_cache_pricing_uses_normalized_input_and_cache_write() {
        let mut prices = HashMap::new();
        prices.insert(
            "anthropic/claude-sonnet-4".to_string(),
            ModelPrice {
                provider_id: "anthropic".into(),
                model: "claude-sonnet-4".into(),
                input_per_million: 3.0,
                output_per_million: 15.0,
                cached_input_per_million: 0.3,
                cache_write_per_million: 3.75,
                ..ModelPrice::default()
            },
        );
        let snap = ConfigSnapshot {
            prices,
            ..ConfigSnapshot::default()
        };
        // Anthropic wire: input=10, cache_read=4, cache_creation=2 -> normalized input_tokens=16
        let u = Usage {
            input_tokens: 16,
            output_tokens: 5,
            cached_input_tokens: 4,
            cache_write_input_tokens: 2,
            reasoning_tokens: 0,
        };
        let cost = estimate_cost_usd(&snap, "anthropic", "claude-sonnet-4", Some(u)).unwrap();
        let expected = (10.0 * 3.0 + 4.0 * 0.3 + 2.0 * 3.75 + 5.0 * 15.0) / 1_000_000.0;
        assert!((cost - expected).abs() < 1e-12);
    }
}
