use async_trait::async_trait;
use rrouter_core::{ClientContext, ContentPart, Fault, GatewayResult, Plugin, PluginAction};

#[derive(Debug, Clone)]
pub struct KeywordGuardrailPlugin {
    blocked_terms: Vec<String>,
}

impl KeywordGuardrailPlugin {
    pub fn new(blocked_terms: Vec<String>) -> Self {
        Self { blocked_terms }
    }
}

#[async_trait]
impl Plugin for KeywordGuardrailPlugin {
    fn name(&self) -> &'static str {
        "example_keyword_guardrail"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        for msg in &cx.request.messages {
            let text = msg.text_joined().to_lowercase();
            for term in &self.blocked_terms {
                if text.contains(&term.to_lowercase()) {
                    return Err(Fault::bad_request("request rejected by guardrail policy"));
                }
            }
        }
        Ok(PluginAction::Continue)
    }
}

#[derive(Debug, Default, Clone)]
pub struct SimplePiiMaskPlugin;

fn mask_emails(input: &str) -> String {
    input
        .split_whitespace()
        .map(|tok| {
            if tok.contains('@') && tok.contains('.') && tok.len() >= 5 {
                "[REDACTED_EMAIL]"
            } else {
                tok
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[async_trait]
impl Plugin for SimplePiiMaskPlugin {
    fn name(&self) -> &'static str {
        "example_pii_mask"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        for msg in &mut cx.request.messages {
            for part in &mut msg.content {
                if let ContentPart::Text { text } = part {
                    *text = mask_emails(text);
                }
            }
        }
        Ok(PluginAction::Continue)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rrouter_core::{ApiFormat, ChatRequest, Message, Role};

    #[tokio::test]
    async fn example_plugins_modify_and_guard_requests() {
        let mut cx = ClientContext::new(
            ApiFormat::OpenAiChat,
            "/v1/chat/completions",
            ChatRequest {
                model: "coder".into(),
                messages: vec![Message::text(
                    Role::User,
                    "Contact alice@example.com please",
                )],
                ..ChatRequest::default()
            },
            None,
            None,
        );

        let pii = SimplePiiMaskPlugin;
        pii.on_client(&mut cx).await.unwrap();
        assert_eq!(
            cx.request.messages[0].text_joined(),
            "Contact [REDACTED_EMAIL] please"
        );

        let guard = KeywordGuardrailPlugin::new(vec!["forbidden".into()]);
        cx.request
            .messages
            .push(Message::text(Role::User, "this is FORBIDDEN"));
        assert!(guard.on_client(&mut cx).await.is_err());
    }
}
