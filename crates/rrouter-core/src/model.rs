use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiFormat {
    #[serde(rename = "openai_chat", alias = "open_ai_chat")]
    OpenAiChat,
    Anthropic,
    #[serde(rename = "openai_responses", alias = "open_ai_responses")]
    OpenAiResponses,
    Gemini,
}

impl ApiFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiChat => "openai_chat",
            Self::Anthropic => "anthropic",
            Self::OpenAiResponses => "openai_responses",
            Self::Gemini => "gemini",
        }
    }
}

impl fmt::Display for ApiFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,

    pub system: Vec<String>,

    pub messages: Vec<Message>,

    #[serde(default)]
    pub tools: Vec<ToolDefinition>,

    #[serde(default)]
    pub options: GenerationOptions,

    #[serde(default)]
    pub stream: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_response_id: Option<String>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,

    #[serde(default)]
    pub extra: Map<String, Value>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_format: Option<ApiFormat>,
}

impl ChatRequest {
    pub fn has_images(&self) -> bool {
        self.messages.iter().any(|m| {
            m.content.iter().any(|p| match p {
                ContentPart::Image { .. } => true,
                ContentPart::ToolResult { images, .. } => !images.is_empty(),
                _ => false,
            })
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: Vec<ContentPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Message {
    pub fn text(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            content: vec![ContentPart::Text { text: text.into() }],
            name: None,
        }
    }

    pub fn text_joined(&self) -> String {
        let mut out = String::new();
        for part in &self.content {
            if let ContentPart::Text { text } = part {
                if !out.is_empty() {
                    out.push('\n');
                }
                out.push_str(text);
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text {
        text: String,
    },
    Image {
        source: ImageSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Audio {
        format: String,
        data: String,
    },
    File {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filename: Option<String>,
        media_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_id: Option<String>,
    },
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    ToolCall {
        id: String,
        name: String,

        arguments: String,
    },
    ToolResult {
        tool_call_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        content: String,
        #[serde(default)]
        is_error: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageSource>,
    },

    Native {
        format: ApiFormat,
        value: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageSource {
    Url { url: String },
    Base64 { media_type: String, data: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    #[serde(default)]
    pub parameters: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strict: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Named { name: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Off,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    Text,
    JsonObject,
    JsonSchema {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        schema: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        strict: Option<bool>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GenerationOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<ToolChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel_tool_calls: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<ReasoningConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cached_input_tokens: u64,
    #[serde(default)]
    pub cache_write_input_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
}

impl Usage {
    pub fn new(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            input_tokens,
            output_tokens,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn merge_max(&mut self, other: &Usage) {
        self.input_tokens = self.input_tokens.max(other.input_tokens);
        self.output_tokens = self.output_tokens.max(other.output_tokens);
        self.cached_input_tokens = self.cached_input_tokens.max(other.cached_input_tokens);
        self.cache_write_input_tokens = self
            .cache_write_input_tokens
            .max(other.cache_write_input_tokens);
        self.reasoning_tokens = self.reasoning_tokens.max(other.reasoning_tokens);
    }

    fn zip(&self, other: &Usage, f: impl Fn(u64, u64) -> u64) -> Usage {
        Usage {
            input_tokens: f(self.input_tokens, other.input_tokens),
            output_tokens: f(self.output_tokens, other.output_tokens),
            cached_input_tokens: f(self.cached_input_tokens, other.cached_input_tokens),
            cache_write_input_tokens: f(
                self.cache_write_input_tokens,
                other.cache_write_input_tokens,
            ),
            reasoning_tokens: f(self.reasoning_tokens, other.reasoning_tokens),
        }
    }
}

impl std::ops::AddAssign<&Usage> for Usage {
    fn add_assign(&mut self, other: &Usage) {
        *self = self.zip(other, u64::saturating_add);
    }
}

impl std::ops::AddAssign for Usage {
    fn add_assign(&mut self, other: Usage) {
        *self += &other;
    }
}

#[derive(Debug, Default, Clone)]
pub struct Totals(Usage);

impl Totals {
    pub fn increment(&mut self, total: &Usage) -> Usage {
        let step = total.zip(&self.0, u64::saturating_sub);
        self.0 += &step;
        step
    }

    pub fn total(&self) -> Usage {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    ContentFilter,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    Start {
        id: String,
        model: String,
    },
    TextDelta {
        text: String,
    },
    RefusalDelta {
        text: String,
    },
    ReasoningDelta {
        text: String,
    },
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallDelta {
        index: usize,
        arguments_delta: String,
    },
    Usage {
        usage: Usage,
    },
    Finish {
        reason: FinishReason,
    },

    KeepAlive {
        comment: String,
    },
    Error {
        code: String,
        message: String,
    },
}

impl StreamEvent {
    pub fn is_content_event(&self) -> bool {
        matches!(
            self,
            Self::TextDelta { .. }
                | Self::RefusalDelta { .. }
                | Self::ReasoningDelta { .. }
                | Self::ToolCallStart { .. }
                | Self::ToolCallDelta { .. }
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AssembledResponse {
    pub id: String,
    pub model: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refusal: String,
    pub reasoning: String,
    pub tool_calls: Vec<AssembledToolCall>,
    pub usage: Option<Usage>,
    pub finish_reason: Option<FinishReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssembledToolCall {
    pub index: usize,
    pub id: String,
    pub name: String,
    pub arguments: String,
}

impl AssembledResponse {
    pub fn from_events(events: &[StreamEvent]) -> Self {
        let mut out = Self::default();
        for ev in events {
            out.apply(ev);
        }
        out
    }

    pub fn apply(&mut self, event: &StreamEvent) {
        match event {
            StreamEvent::Start { id, model } => {
                if !id.is_empty() {
                    self.id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
            }
            StreamEvent::TextDelta { text } => self.text.push_str(text),
            StreamEvent::RefusalDelta { text } => self.refusal.push_str(text),
            StreamEvent::ReasoningDelta { text } => self.reasoning.push_str(text),
            StreamEvent::ToolCallStart { index, id, name } => {
                if let Some(existing) = self.tool_calls.iter_mut().find(|tc| tc.index == *index) {
                    if !id.is_empty() {
                        existing.id = id.clone();
                    }
                    if !name.is_empty() {
                        existing.name = name.clone();
                    }
                } else {
                    self.tool_calls.push(AssembledToolCall {
                        index: *index,
                        id: id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                    });
                }
            }
            StreamEvent::ToolCallDelta {
                index,
                arguments_delta,
            } => {
                if let Some(existing) = self.tool_calls.iter_mut().find(|tc| tc.index == *index) {
                    existing.arguments.push_str(arguments_delta);
                } else {
                    self.tool_calls.push(AssembledToolCall {
                        index: *index,
                        id: format!("call_{index}"),
                        name: String::new(),
                        arguments: arguments_delta.clone(),
                    });
                }
            }
            StreamEvent::Usage { usage } => {
                if let Some(u) = &mut self.usage {
                    u.merge_max(usage);
                } else {
                    self.usage = Some(*usage);
                }
            }
            StreamEvent::Finish { reason } => {
                self.finish_reason = Some(*reason);
            }
            StreamEvent::KeepAlive { .. } | StreamEvent::Error { .. } => {}
        }
    }

    pub fn to_events(&self) -> Vec<StreamEvent> {
        let mut events = Vec::new();
        events.push(StreamEvent::Start {
            id: if self.id.is_empty() {
                format!("resp_{}", uuid::Uuid::new_v4().simple())
            } else {
                self.id.clone()
            },
            model: self.model.clone(),
        });
        if !self.reasoning.is_empty() {
            events.push(StreamEvent::ReasoningDelta {
                text: self.reasoning.clone(),
            });
        }
        if !self.text.is_empty() {
            events.push(StreamEvent::TextDelta {
                text: self.text.clone(),
            });
        }
        if !self.refusal.is_empty() {
            events.push(StreamEvent::RefusalDelta {
                text: self.refusal.clone(),
            });
        }
        for tc in &self.tool_calls {
            events.push(StreamEvent::ToolCallStart {
                index: tc.index,
                id: tc.id.clone(),
                name: tc.name.clone(),
            });
            if !tc.arguments.is_empty() {
                events.push(StreamEvent::ToolCallDelta {
                    index: tc.index,
                    arguments_delta: tc.arguments.clone(),
                });
            }
        }
        if let Some(usage) = self.usage {
            events.push(StreamEvent::Usage { usage });
        }
        let fallback_reason = if !self.tool_calls.is_empty() {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        };
        events.push(StreamEvent::Finish {
            reason: self.finish_reason.unwrap_or(fallback_reason),
        });
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assembled_response_roundtrip() {
        let events = vec![
            StreamEvent::Start {
                id: "msg_1".into(),
                model: "gpt-4o".into(),
            },
            StreamEvent::ReasoningDelta {
                text: "thinking".into(),
            },
            StreamEvent::TextDelta {
                text: "Hello ".into(),
            },
            StreamEvent::TextDelta {
                text: "world".into(),
            },
            StreamEvent::ToolCallStart {
                index: 0,
                id: "call_1".into(),
                name: "get_weather".into(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                arguments_delta: "{\"city\":".into(),
            },
            StreamEvent::ToolCallDelta {
                index: 0,
                arguments_delta: "\"Jakarta\"}".into(),
            },
            StreamEvent::Usage {
                usage: Usage::new(10, 20),
            },
            StreamEvent::Finish {
                reason: FinishReason::ToolCalls,
            },
        ];

        let assembled = AssembledResponse::from_events(&events);
        assert_eq!(assembled.id, "msg_1");
        assert_eq!(assembled.text, "Hello world");
        assert_eq!(assembled.reasoning, "thinking");
        assert_eq!(assembled.tool_calls.len(), 1);
        assert_eq!(assembled.tool_calls[0].arguments, "{\"city\":\"Jakarta\"}");
        assert_eq!(assembled.usage, Some(Usage::new(10, 20)));
        assert_eq!(assembled.finish_reason, Some(FinishReason::ToolCalls));
    }

    #[test]
    fn usage_addition_saturates() {
        let mut u = Usage::new(u64::MAX, 1);
        u += Usage::new(5, 2);
        assert_eq!(u.input_tokens, u64::MAX);
        assert_eq!(u.output_tokens, 3);
    }
}
