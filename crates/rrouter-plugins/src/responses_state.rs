use async_trait::async_trait;
use rrouter_core::{
    ApiFormat, AssembledResponse, ClientContext, ContentPart, Fault, GatewayResult, Message,
    Plugin, PluginAction, Role,
};
use rrouter_store::GatewayStore;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ResponsesStatePlugin {
    store: Arc<GatewayStore>,
    enabled: bool,
    ttl_hours: i64,
}

impl ResponsesStatePlugin {
    pub fn new(store: Arc<GatewayStore>, enabled: bool, ttl_hours: i64) -> Self {
        Self {
            store,
            enabled,
            ttl_hours,
        }
    }

    pub fn save_turn(
        &self,
        owner: Option<&str>,
        response_id: &str,
        model: &str,
        prior_messages: &[Message],
        assembled: &AssembledResponse,
        store_opt: Option<bool>,
    ) {
        if !self.enabled || store_opt == Some(false) {
            return;
        }
        let mut full = prior_messages.to_vec();
        let mut assistant_parts = Vec::new();
        if !assembled.text.is_empty() {
            assistant_parts.push(ContentPart::Text {
                text: assembled.text.clone(),
            });
        }
        for tc in &assembled.tool_calls {
            assistant_parts.push(ContentPart::ToolCall {
                id: tc.id.clone(),
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            });
        }
        if !assistant_parts.is_empty() {
            full.push(Message {
                role: Role::Assistant,
                content: assistant_parts,
                name: None,
            });
        }
        self.store.put_response_state_nonblocking(
            &scoped_id(owner, response_id),
            model,
            &full,
            self.ttl_hours,
        );
    }
}

fn scoped_id(owner: Option<&str>, response_id: &str) -> String {
    format!("{}:{response_id}", owner.unwrap_or("local"))
}

#[async_trait]
impl Plugin for ResponsesStatePlugin {
    fn name(&self) -> &'static str {
        "responses_state"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        if cx.client_format != ApiFormat::OpenAiResponses || !self.enabled {
            return Ok(PluginAction::Continue);
        }
        if let Some(ref prev_id) = cx.request.previous_response_id {
            let owner = cx.key_profile.as_ref().map(|p| p.key_id.as_str());
            let Some(mut history) = self
                .store
                .get_response_state_async(&scoped_id(owner, prev_id))
                .await?
            else {
                return Err(Fault::not_found(
                    "previous_response_id not found or expired",
                ));
            };
            history.append(&mut cx.request.messages);
            cx.request.messages = history;
        }
        Ok(PluginAction::Continue)
    }
}
