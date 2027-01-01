use async_trait::async_trait;
use rrouter_core::{ClientContext, ContentPart, GatewayResult, Plugin, PluginAction};
use rrouter_store::GatewayStore;
use std::sync::Arc;
use wildmatch::WildMatch;

fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            let _ = chars.next();
            for next in chars.by_ref() {
                if next.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn compress_tool_text(input: &str, max_chars: usize) -> (String, usize) {
    let orig_chars = input.chars().count();
    if orig_chars == 0 {
        return (String::new(), 0);
    }

    let no_ansi = strip_ansi_codes(input);
    let mut cleaned_lines: Vec<&str> = Vec::new();
    let mut blank_streak = 0usize;

    for raw_line in no_ansi.lines() {
        let trimmed_end = raw_line.trim_end_matches([' ', '\t', '\r']);
        if trimmed_end.is_empty() {
            blank_streak += 1;
            if blank_streak <= 1 {
                cleaned_lines.push("");
            }
        } else {
            blank_streak = 0;
            cleaned_lines.push(trimmed_end);
        }
    }

    let mut deduped = String::with_capacity(no_ansi.len());
    let mut idx = 0usize;
    while idx < cleaned_lines.len() {
        let current = cleaned_lines[idx];
        let mut repeat = 1usize;
        while !current.is_empty()
            && idx + repeat < cleaned_lines.len()
            && cleaned_lines[idx + repeat] == current
        {
            repeat += 1;
        }
        if !deduped.is_empty() {
            deduped.push('\n');
        }
        deduped.push_str(current);
        if repeat > 3 {
            deduped.push_str(&format!("\n... [repeated {} more times]", repeat - 1));
            idx += repeat;
        } else {
            idx += 1;
        }
    }

    let cap = max_chars.max(256);
    let char_indices: Vec<(usize, char)> = deduped.char_indices().collect();
    let after_len = char_indices.len();

    let final_str = if after_len > cap {
        let head_chars = (cap * 6) / 10;
        let tail_chars = (cap * 3) / 10;
        let omitted = after_len.saturating_sub(head_chars + tail_chars);
        let head_end = char_indices
            .get(head_chars)
            .map(|&(b, _)| b)
            .unwrap_or(deduped.len());
        let tail_start = char_indices
            .get(after_len.saturating_sub(tail_chars))
            .map(|&(b, _)| b)
            .unwrap_or(0);
        format!(
            "{}\n...[rrouter compressed {} chars]...\n{}",
            &deduped[..head_end],
            omitted,
            &deduped[tail_start..]
        )
    } else {
        deduped
    };

    let final_chars = final_str.chars().count();
    if final_chars < orig_chars {
        (final_str, orig_chars - final_chars)
    } else {
        (input.to_string(), 0)
    }
}

#[derive(Debug, Clone)]
pub struct ToolCompressionPlugin {
    store: Arc<GatewayStore>,
    default_enabled: bool,
    max_chars: usize,
}

impl ToolCompressionPlugin {
    pub fn new(store: Arc<GatewayStore>, default_enabled: bool, max_chars: usize) -> Self {
        Self {
            store,
            default_enabled,
            max_chars: max_chars.max(256),
        }
    }

    fn is_enabled_for_model(&self, model: &str) -> bool {
        let snap = self.store.snapshot();
        if let Some(rc) = snap.routes.get(model).filter(|r| r.enabled) {
            if let Some(override_flag) = rc.compress_tool_output {
                return override_flag;
            }
        } else {
            for rc in snap
                .routes
                .values()
                .filter(|r| r.enabled && (r.name.contains('*') || r.name.contains('?')))
            {
                if WildMatch::new(&rc.name).matches(model) {
                    if let Some(override_flag) = rc.compress_tool_output {
                        return override_flag;
                    }
                }
            }
        }
        self.default_enabled
    }
}

#[async_trait]
impl Plugin for ToolCompressionPlugin {
    fn name(&self) -> &'static str {
        "tool_compression"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        let target_model = if cx.request.model.trim().is_empty() {
            cx.key_profile
                .as_ref()
                .and_then(|p| p.default_route.as_deref())
                .unwrap_or("")
        } else {
            cx.request.model.trim()
        };

        if !self.is_enabled_for_model(target_model) {
            return Ok(PluginAction::Continue);
        }

        let mut total_saved = 0usize;
        for msg in &mut cx.request.messages {
            for part in &mut msg.content {
                if let ContentPart::ToolResult { content, .. } = part {
                    let (compressed, saved) = compress_tool_text(content, self.max_chars);
                    if saved > 0 {
                        *content = compressed;
                        total_saved = total_saved.saturating_add(saved);
                    }
                }
            }
        }

        if total_saved > 0 {
            cx.response_headers.insert(
                "x-rrouter-compressed-chars".to_string(),
                total_saved.to_string(),
            );
        }
        Ok(PluginAction::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_collapses_repeats_and_truncates_utf8_safely() {
        let mut noisy = String::from("\x1b[32mPASS\x1b[0m src/lib.rs   \n\n\n\n");
        for _ in 0..10 {
            noisy.push_str("identical warning line\n");
        }
        noisy.push_str(&"🚀🔥".repeat(400));

        let (compressed, saved) = compress_tool_text(&noisy, 300);
        assert!(saved > 500);
        assert!(!compressed.contains("\x1b["));
        assert!(
            compressed.contains("repeated 9 more times")
                || compressed.contains("rrouter compressed")
        );
    }
}
