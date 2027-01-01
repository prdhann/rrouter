use rrouter_core::{
    ApiFormat, AssembledResponse, ChatRequest, ContentPart, Fault, FinishReason, GatewayResult,
    GenerationOptions, ImageSource, Message, ReasoningConfig, ReasoningEffort, ResponseFormat,
    Role, StreamEvent, ToolChoice, ToolDefinition, Usage,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::sse::SseParser;
use crate::{StreamDecoder, StreamEncoder};

const KNOWN_REQ_FIELDS: &[&str] = &[
    "model",
    "system",
    "messages",
    "tools",
    "tool_choice",
    "max_tokens",
    "temperature",
    "top_p",
    "top_k",
    "stop_sequences",
    "stream",
    "thinking",
    "metadata",
];

pub fn decode_request(body: &[u8]) -> GatewayResult<ChatRequest> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid Anthropic Messages JSON: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| Fault::bad_request("request body must be a JSON object"))?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut system = Vec::new();
    match obj.get("system") {
        Some(Value::String(s)) if !s.is_empty() => system.push(s.clone()),
        Some(Value::Array(arr)) => {
            for b in arr {
                if let Some(t) = b.get("text").and_then(Value::as_str) {
                    system.push(t.to_string());
                }
            }
        }
        _ => {}
    }

    let mut messages = Vec::new();
    if let Some(arr) = obj.get("messages").and_then(Value::as_array) {
        for item in arr {
            let role = match item.get("role").and_then(Value::as_str).unwrap_or("user") {
                "assistant" => Role::Assistant,
                _ => Role::User,
            };
            let mut parts = Vec::new();
            match item.get("content") {
                Some(Value::String(s)) => {
                    parts.push(ContentPart::Text { text: s.clone() });
                }
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
                        match btype {
                            "text" => {
                                if let Some(t) = b.get("text").and_then(Value::as_str) {
                                    parts.push(ContentPart::Text {
                                        text: t.to_string(),
                                    });
                                }
                            }
                            "thinking" => {
                                if let Some(t) = b.get("thinking").and_then(Value::as_str) {
                                    parts.push(ContentPart::Reasoning {
                                        text: t.to_string(),
                                        signature: b
                                            .get("signature")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                    });
                                }
                            }
                            "image" => {
                                if let Some(src) = b.get("source") {
                                    let stype =
                                        src.get("type").and_then(Value::as_str).unwrap_or("");
                                    if stype == "base64" {
                                        parts.push(ContentPart::Image {
                                            source: ImageSource::Base64 {
                                                media_type: src
                                                    .get("media_type")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("image/png")
                                                    .to_string(),
                                                data: src
                                                    .get("data")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .to_string(),
                                            },
                                            detail: None,
                                        });
                                    } else if stype == "url" {
                                        parts.push(ContentPart::Image {
                                            source: ImageSource::Url {
                                                url: src
                                                    .get("url")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .to_string(),
                                            },
                                            detail: None,
                                        });
                                    }
                                }
                            }
                            "document" => {
                                if let Some(src) = b.get("source") {
                                    let stype =
                                        src.get("type").and_then(Value::as_str).unwrap_or("");
                                    let filename =
                                        b.get("title").and_then(Value::as_str).map(str::to_string);
                                    if stype == "base64" {
                                        parts.push(ContentPart::File {
                                            filename,
                                            media_type: src
                                                .get("media_type")
                                                .and_then(Value::as_str)
                                                .unwrap_or("application/pdf")
                                                .to_string(),
                                            data: Some(
                                                src.get("data")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .to_string(),
                                            ),
                                            url: None,
                                            file_id: None,
                                        });
                                    } else if stype == "url" {
                                        parts.push(ContentPart::File {
                                            filename,
                                            media_type: "application/pdf".to_string(),
                                            data: None,
                                            url: Some(
                                                src.get("url")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("")
                                                    .to_string(),
                                            ),
                                            file_id: None,
                                        });
                                    }
                                }
                            }
                            "tool_use" => {
                                let id = b
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let name = b
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let arguments = b
                                    .get("input")
                                    .map(|i| {
                                        serde_json::to_string(i).unwrap_or_else(|_| "{}".into())
                                    })
                                    .unwrap_or_else(|| "{}".into());
                                parts.push(ContentPart::ToolCall {
                                    id,
                                    name,
                                    arguments,
                                });
                            }
                            "tool_result" => {
                                let tool_call_id = b
                                    .get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_string();
                                let mut images = Vec::new();
                                let content = match b.get("content") {
                                    Some(Value::String(s)) => s.clone(),
                                    Some(Value::Array(arr)) => {
                                        let mut texts = Vec::new();
                                        for x in arr {
                                            let xtype =
                                                x.get("type").and_then(Value::as_str).unwrap_or("");
                                            if xtype == "image" {
                                                if let Some(src) = x.get("source") {
                                                    let stype = src
                                                        .get("type")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("");
                                                    if stype == "base64" {
                                                        images.push(ImageSource::Base64 {
                                                            media_type: src
                                                                .get("media_type")
                                                                .and_then(Value::as_str)
                                                                .unwrap_or("image/png")
                                                                .to_string(),
                                                            data: src
                                                                .get("data")
                                                                .and_then(Value::as_str)
                                                                .unwrap_or("")
                                                                .to_string(),
                                                        });
                                                    } else if stype == "url" {
                                                        images.push(ImageSource::Url {
                                                            url: src
                                                                .get("url")
                                                                .and_then(Value::as_str)
                                                                .unwrap_or("")
                                                                .to_string(),
                                                        });
                                                    }
                                                }
                                            } else if let Some(t) =
                                                x.get("text").and_then(Value::as_str)
                                            {
                                                texts.push(t);
                                            }
                                        }
                                        texts.join("\n")
                                    }
                                    _ => String::new(),
                                };
                                let is_error =
                                    b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                                parts.push(ContentPart::ToolResult {
                                    tool_call_id,
                                    name: None,
                                    content,
                                    is_error,
                                    images,
                                });
                            }
                            _ => {
                                parts.push(ContentPart::Native {
                                    format: ApiFormat::Anthropic,
                                    value: b.clone(),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }

            let all_tool_results = !parts.is_empty()
                && parts
                    .iter()
                    .all(|p| matches!(p, ContentPart::ToolResult { .. }));
            messages.push(Message {
                role: if all_tool_results { Role::Tool } else { role },
                content: parts,
                name: None,
            });
        }
    }

    let mut tools = Vec::new();
    if let Some(arr) = obj.get("tools").and_then(Value::as_array) {
        for t in arr {
            if let Some(name) = t.get("name").and_then(Value::as_str) {
                tools.push(ToolDefinition {
                    name: name.to_string(),
                    description: t
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    parameters: t
                        .get("input_schema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                    strict: None,
                });
            }
        }
    }

    let tool_choice = obj.get("tool_choice").and_then(|tc| {
        let typ = tc.get("type").and_then(Value::as_str)?;
        match typ {
            "auto" => Some(ToolChoice::Auto),
            "none" => Some(ToolChoice::None),
            "any" => Some(ToolChoice::Required),
            "tool" => tc
                .get("name")
                .and_then(Value::as_str)
                .map(|n| ToolChoice::Named {
                    name: n.to_string(),
                }),
            _ => None,
        }
    });

    let reasoning = obj.get("thinking").and_then(|th| {
        let typ = th.get("type").and_then(Value::as_str)?;
        if typ == "disabled" {
            Some(ReasoningConfig {
                effort: Some(ReasoningEffort::Off),
                budget_tokens: Some(0),
                summary: None,
            })
        } else {
            Some(ReasoningConfig {
                effort: None,
                budget_tokens: th.get("budget_tokens").and_then(Value::as_u64),
                summary: Some(true),
            })
        }
    });

    let stop = obj
        .get("stop_sequences")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    let options = GenerationOptions {
        max_output_tokens: obj.get("max_tokens").and_then(Value::as_u64),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: obj.get("top_k").and_then(Value::as_u64),
        n: None,
        seed: None,
        presence_penalty: None,
        frequency_penalty: None,
        stop,
        tool_choice,
        parallel_tool_calls: obj
            .get("tool_choice")
            .and_then(|tc| tc.get("disable_parallel_tool_use"))
            .and_then(Value::as_bool)
            .map(|disabled| !disabled),
        reasoning,
        response_format: None,
    };

    let mut extra = Map::new();
    for (k, val) in obj {
        if !KNOWN_REQ_FIELDS.contains(&k.as_str()) {
            extra.insert(k.clone(), val.clone());
        }
    }

    Ok(ChatRequest {
        model,
        system,
        messages,
        tools,
        options,
        stream: obj.get("stream").and_then(Value::as_bool).unwrap_or(false),
        previous_response_id: None,
        store: None,
        user: obj
            .get("metadata")
            .and_then(|m| m.get("user_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        extra,
        source_format: Some(ApiFormat::Anthropic),
    })
}

pub const DEFAULT_MAX_TOKENS: u64 = 4096;

pub fn encode_request(req: &ChatRequest) -> GatewayResult<Value> {
    encode_request_with_default_max_tokens(req, DEFAULT_MAX_TOKENS)
}

pub fn encode_request_with_default_max_tokens(
    req: &ChatRequest,
    default_max_tokens: u64,
) -> GatewayResult<Value> {
    let mut obj = Map::new();
    if req.source_format == Some(ApiFormat::Anthropic) {
        for (k, v) in &req.extra {
            obj.insert(k.clone(), v.clone());
        }
    }
    obj.insert("model".into(), json!(req.model));
    obj.insert(
        "max_tokens".into(),
        json!(req
            .options
            .max_output_tokens
            .unwrap_or_else(|| default_max_tokens.max(1))),
    );

    if !req.system.is_empty() {
        obj.insert("system".into(), json!(req.system.join("\n\n")));
    }

    let mut msgs = Vec::new();
    for m in &req.messages {
        let role = match m.role {
            Role::Assistant => "assistant",
            _ => "user",
        };
        let mut blocks = Vec::new();
        for p in &m.content {
            match p {
                ContentPart::Text { text } => {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                ContentPart::Reasoning { text, signature } => {
                    let mut b = Map::new();
                    b.insert("type".into(), json!("thinking"));
                    b.insert("thinking".into(), json!(text));
                    if let Some(sig) = signature {
                        b.insert("signature".into(), json!(sig));
                    }
                    blocks.push(Value::Object(b));
                }
                ContentPart::Image { source, .. } => match source {
                    ImageSource::Base64 { media_type, data } => {
                        blocks.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data,
                            }
                        }));
                    }
                    ImageSource::Url { url } => {
                        blocks.push(json!({
                            "type": "image",
                            "source": { "type": "url", "url": url }
                        }));
                    }
                },
                ContentPart::Audio { .. } => {
                    return Err(Fault::bad_request(
                        "Anthropic Messages API does not support audio input parts",
                    ));
                }
                ContentPart::File {
                    filename,
                    media_type,
                    data,
                    url,
                    file_id: _,
                } => {
                    let source = if let Some(d) = data {
                        json!({
                            "type": "base64",
                            "media_type": media_type,
                            "data": d,
                        })
                    } else if let Some(u) = url {
                        json!({
                            "type": "url",
                            "url": u,
                        })
                    } else {
                        return Err(Fault::bad_request(
                            "Anthropic Messages API requires inline base64 data or URL for document parts (file_id is not supported)",
                        ));
                    };
                    let mut doc = Map::new();
                    doc.insert("type".into(), json!("document"));
                    doc.insert("source".into(), source);
                    if let Some(title) = filename {
                        doc.insert("title".into(), json!(title));
                    }
                    blocks.push(Value::Object(doc));
                }
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    let input: Value = if arguments.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(arguments).map_err(|e| {
                            Fault::bad_request(format!(
                                "invalid JSON in tool call arguments for `{name}`: {e}"
                            ))
                        })?
                    };
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": input,
                    }));
                }
                ContentPart::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    images,
                    ..
                } => {
                    let mut b = Map::new();
                    b.insert("type".into(), json!("tool_result"));
                    b.insert("tool_use_id".into(), json!(tool_call_id));
                    if images.is_empty() {
                        b.insert("content".into(), json!(content));
                    } else {
                        let mut tr_blocks = Vec::new();
                        if !content.is_empty() {
                            tr_blocks.push(json!({ "type": "text", "text": content }));
                        }
                        for img in images {
                            match img {
                                ImageSource::Base64 { media_type, data } => {
                                    tr_blocks.push(json!({
                                        "type": "image",
                                        "source": {
                                            "type": "base64",
                                            "media_type": media_type,
                                            "data": data,
                                        }
                                    }));
                                }
                                ImageSource::Url { url } => {
                                    tr_blocks.push(json!({
                                        "type": "image",
                                        "source": { "type": "url", "url": url }
                                    }));
                                }
                            }
                        }
                        b.insert("content".into(), Value::Array(tr_blocks));
                    }
                    if *is_error {
                        b.insert("is_error".into(), json!(true));
                    }
                    blocks.push(Value::Object(b));
                }
                ContentPart::Native { format, value } if *format == ApiFormat::Anthropic => {
                    blocks.push(value.clone());
                }
                ContentPart::Native { .. } => {}
            }
        }
        if !blocks.is_empty() {
            let can_merge = msgs
                .last()
                .and_then(|last: &Value| last.get("role"))
                .and_then(Value::as_str)
                == Some(role);
            if can_merge {
                if let Some(last_blocks) = msgs
                    .last_mut()
                    .and_then(|last| last.get_mut("content"))
                    .and_then(Value::as_array_mut)
                {
                    last_blocks.extend(blocks);
                    continue;
                }
            }
            msgs.push(json!({ "role": role, "content": blocks }));
        }
    }
    obj.insert("messages".into(), Value::Array(msgs));

    if !req.tools.is_empty() {
        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut m = Map::new();
                m.insert("name".into(), json!(t.name));
                if let Some(ref d) = t.description {
                    m.insert("description".into(), json!(d));
                }
                m.insert("input_schema".into(), t.parameters.clone());
                Value::Object(m)
            })
            .collect();
        obj.insert("tools".into(), Value::Array(tools_json));
    }

    let disable_parallel = req.options.parallel_tool_calls == Some(false);
    if let Some(ref tc) = req.options.tool_choice {
        let mut tc_obj = Map::new();
        match tc {
            ToolChoice::Auto => {
                tc_obj.insert("type".into(), json!("auto"));
                if disable_parallel {
                    tc_obj.insert("disable_parallel_tool_use".into(), json!(true));
                }
            }
            ToolChoice::None => {
                tc_obj.insert("type".into(), json!("none"));
            }
            ToolChoice::Required => {
                tc_obj.insert("type".into(), json!("any"));
                if disable_parallel {
                    tc_obj.insert("disable_parallel_tool_use".into(), json!(true));
                }
            }
            ToolChoice::Named { name } => {
                tc_obj.insert("type".into(), json!("tool"));
                tc_obj.insert("name".into(), json!(name));
                if disable_parallel {
                    tc_obj.insert("disable_parallel_tool_use".into(), json!(true));
                }
            }
        }
        obj.insert("tool_choice".into(), Value::Object(tc_obj));
    } else if disable_parallel && !req.tools.is_empty() {
        obj.insert(
            "tool_choice".into(),
            json!({ "type": "auto", "disable_parallel_tool_use": true }),
        );
    }

    if let Some(ref rf) = req.options.response_format {
        match rf {
            ResponseFormat::Text => {}
            ResponseFormat::JsonObject => {
                return Err(Fault::bad_request(
                    "Anthropic Messages API requires response_format type `json_schema` (unconstrained `json_object` is not supported)",
                ));
            }
            ResponseFormat::JsonSchema { schema, .. } => {
                obj.insert(
                    "output_config".into(),
                    json!({
                        "format": {
                            "type": "json_schema",
                            "schema": schema,
                        }
                    }),
                );
            }
        }
    }

    if let Some(ref u) = req.user {
        obj.insert("metadata".into(), json!({ "user_id": u }));
    }

    if let Some(v) = req.options.temperature {
        obj.insert("temperature".into(), json!(v));
    }
    if let Some(v) = req.options.top_p {
        obj.insert("top_p".into(), json!(v));
    }
    if let Some(v) = req.options.top_k {
        obj.insert("top_k".into(), json!(v));
    }
    if !req.options.stop.is_empty() {
        obj.insert("stop_sequences".into(), json!(req.options.stop));
    }
    if let Some(ref r) = req.options.reasoning {
        if r.effort == Some(ReasoningEffort::Off) {
            obj.insert("thinking".into(), json!({ "type": "disabled" }));
        } else {
            let budget = r.budget_tokens.unwrap_or(match r.effort {
                Some(ReasoningEffort::Low) => 2048,
                Some(ReasoningEffort::High) => 16384,
                _ => 8192,
            });
            obj.insert(
                "thinking".into(),
                json!({ "type": "enabled", "budget_tokens": budget }),
            );
            if req.options.max_output_tokens.is_none() {
                let current_max = obj.get("max_tokens").and_then(Value::as_u64).unwrap_or(0);
                if current_max <= budget {
                    obj.insert("max_tokens".into(), json!(budget.saturating_add(1024)));
                }
            }
        }
    }
    if req.stream {
        obj.insert("stream".into(), json!(true));
    }

    Ok(Value::Object(obj))
}

pub fn decode_response(body: &[u8]) -> GatewayResult<AssembledResponse> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::provider_network(format!("invalid Anthropic response JSON: {e}")))?;

    let id = v
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let model = v
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut events = vec![StreamEvent::Start { id, model }];

    let mut tool_idx = 0usize;
    if let Some(blocks) = v.get("content").and_then(Value::as_array) {
        for b in blocks {
            match b.get("type").and_then(Value::as_str).unwrap_or("") {
                "thinking" => {
                    if let Some(t) = b.get("thinking").and_then(Value::as_str) {
                        events.push(StreamEvent::ReasoningDelta {
                            text: t.to_string(),
                        });
                    }
                }
                "text" => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        events.push(StreamEvent::TextDelta {
                            text: t.to_string(),
                        });
                    }
                }
                "tool_use" => {
                    let id = b
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = b
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = b
                        .get("input")
                        .map(|i| serde_json::to_string(i).unwrap_or_else(|_| "{}".into()))
                        .unwrap_or_else(|| "{}".into());
                    events.push(StreamEvent::ToolCallStart {
                        index: tool_idx,
                        id,
                        name,
                    });
                    events.push(StreamEvent::ToolCallDelta {
                        index: tool_idx,
                        arguments_delta: args,
                    });
                    tool_idx += 1;
                }
                _ => {}
            }
        }
    }

    if let Some(u) = parse_anthropic_usage(v.get("usage")) {
        events.push(StreamEvent::Usage { usage: u });
    }
    events.push(StreamEvent::Finish {
        reason: map_anthropic_stop(v.get("stop_reason").and_then(Value::as_str)),
    });

    Ok(AssembledResponse::from_events(&events))
}

pub fn encode_response(resp: &AssembledResponse) -> Value {
    try_encode_response(resp).unwrap_or_else(|e| {
        json!({
            "type": "error",
            "error": {
                "type": e.code,
                "message": e.message,
            }
        })
    })
}

pub fn try_encode_response(resp: &AssembledResponse) -> GatewayResult<Value> {
    let mut content = Vec::new();
    if !resp.reasoning.is_empty() {
        content.push(json!({ "type": "thinking", "thinking": resp.reasoning }));
    }
    if !resp.text.is_empty() {
        content.push(json!({ "type": "text", "text": resp.text }));
    }
    if !resp.refusal.is_empty() {
        content.push(json!({ "type": "text", "text": resp.refusal }));
    }
    for tc in &resp.tool_calls {
        let input: Value = if tc.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&tc.arguments).map_err(|e| {
                Fault::provider_network(format!(
                    "invalid JSON in tool call arguments for `{}`: {e}",
                    tc.name
                ))
            })?
        };
        content.push(json!({
            "type": "tool_use",
            "id": tc.id,
            "name": tc.name,
            "input": input,
        }));
    }

    let stop_reason = match resp.finish_reason.unwrap_or(FinishReason::Stop) {
        FinishReason::Stop => "end_turn",
        FinishReason::Length => "max_tokens",
        FinishReason::ToolCalls => "tool_use",
        FinishReason::ContentFilter => "refusal",
        FinishReason::Error => "end_turn",
    };

    let usage = resp.usage.unwrap_or_default();
    let wire_input_tokens = usage
        .input_tokens
        .saturating_sub(usage.cached_input_tokens)
        .saturating_sub(usage.cache_write_input_tokens);
    Ok(json!({
        "id": if resp.id.is_empty() { format!("msg_{}", uuid::Uuid::new_v4().simple()) } else { resp.id.clone() },
        "type": "message",
        "role": "assistant",
        "model": resp.model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": {
            "input_tokens": wire_input_tokens,
            "output_tokens": usage.output_tokens,
            "cache_read_input_tokens": usage.cached_input_tokens,
            "cache_creation_input_tokens": usage.cache_write_input_tokens,
        }
    }))
}

fn parse_anthropic_usage(val: Option<&Value>) -> Option<Usage> {
    let u = val?.as_object()?;
    let base_input = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let cached = u
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = u
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(Usage {
        input_tokens: base_input
            .saturating_add(cached)
            .saturating_add(cache_write),
        output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        cached_input_tokens: cached,
        cache_write_input_tokens: cache_write,
        reasoning_tokens: 0,
    })
}

fn map_anthropic_stop(reason: Option<&str>) -> FinishReason {
    match reason {
        Some("max_tokens") => FinishReason::Length,
        Some("tool_use") => FinishReason::ToolCalls,
        Some("refusal") => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}

#[derive(Debug, Default)]
pub struct AnthropicStreamDecoder {
    sse: SseParser,

    block_to_tool_idx: HashMap<usize, usize>,
    next_tool_idx: usize,
    accumulated_usage: Usage,
}

impl StreamDecoder for AnthropicStreamDecoder {
    fn decode_chunk(&mut self, chunk: &[u8]) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let frames = match self.sse.push_checked(chunk) {
            Ok(f) => f,
            Err(msg) => {
                return vec![StreamEvent::Error {
                    code: "sse_buffer_overflow".into(),
                    message: msg.into(),
                }];
            }
        };
        for frame in frames {
            self.handle_frame(frame.event, frame.data, frame.is_comment, &mut out);
        }
        out
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        for frame in self.sse.finish() {
            self.handle_frame(frame.event, frame.data, frame.is_comment, &mut out);
        }
        out
    }
}

impl AnthropicStreamDecoder {
    fn handle_frame(
        &mut self,
        event: Option<String>,
        data: String,
        is_comment: bool,
        out: &mut Vec<StreamEvent>,
    ) {
        if is_comment {
            out.push(StreamEvent::KeepAlive { comment: data });
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
            return;
        };
        let ev_type = event
            .as_deref()
            .or_else(|| v.get("type").and_then(Value::as_str))
            .unwrap_or("");

        match ev_type {
            "ping" => out.push(StreamEvent::KeepAlive {
                comment: "ping".into(),
            }),
            "message_start" => {
                if let Some(msg) = v.get("message") {
                    let id = msg
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let model = msg
                        .get("model")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    out.push(StreamEvent::Start { id, model });
                    if let Some(u) = parse_anthropic_usage(msg.get("usage")) {
                        self.accumulated_usage.merge_max(&u);
                    }
                }
            }
            "content_block_start" => {
                let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(cb) = v.get("content_block") {
                    if cb.get("type").and_then(Value::as_str) == Some("tool_use") {
                        let tool_idx = self.next_tool_idx;
                        self.next_tool_idx += 1;
                        self.block_to_tool_idx.insert(idx, tool_idx);
                        out.push(StreamEvent::ToolCallStart {
                            index: tool_idx,
                            id: cb
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            name: cb
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        });
                    }
                }
            }
            "content_block_delta" => {
                let idx = v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = v.get("delta") {
                    match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                out.push(StreamEvent::TextDelta {
                                    text: t.to_string(),
                                });
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str) {
                                out.push(StreamEvent::ReasoningDelta {
                                    text: t.to_string(),
                                });
                            }
                        }
                        "input_json_delta" => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            {
                                let tool_idx =
                                    self.block_to_tool_idx.get(&idx).copied().unwrap_or(idx);
                                out.push(StreamEvent::ToolCallDelta {
                                    index: tool_idx,
                                    arguments_delta: partial.to_string(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(u) = parse_anthropic_usage(v.get("usage")) {
                    self.accumulated_usage.merge_max(&u);
                    out.push(StreamEvent::Usage {
                        usage: self.accumulated_usage,
                    });
                }
                if let Some(sr) = v
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    out.push(StreamEvent::Finish {
                        reason: map_anthropic_stop(Some(sr)),
                    });
                }
            }
            "error" => {
                let code = v
                    .get("error")
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("api_error")
                    .to_string();
                let message = v
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error")
                    .to_string();
                out.push(StreamEvent::Error { code, message });
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
struct QueuedTool {
    tool_idx: usize,
    id: String,
    name: String,
    buffered_args: String,
}

#[derive(Debug, Default)]
pub struct AnthropicStreamEncoder {
    id: String,
    model: String,
    started: bool,
    next_block_index: usize,
    active_block_type: Option<ActiveBlock>,
    queued_tools: Vec<QueuedTool>,
    last_usage: Usage,
    finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBlock {
    Thinking(usize),
    Text(usize),
    Tool { block_idx: usize, tool_idx: usize },
}

impl AnthropicStreamEncoder {
    fn sse(event: &str, payload: Value) -> String {
        format!("event: {event}\ndata: {payload}\n\n")
    }

    fn ensure_started(&mut self, out: &mut Vec<String>) {
        if !self.started {
            if self.id.is_empty() {
                self.id = format!("msg_{}", uuid::Uuid::new_v4().simple());
            }
            out.push(Self::sse(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": self.id,
                        "type": "message",
                        "role": "assistant",
                        "content": [],
                        "model": self.model,
                        "stop_reason": Value::Null,
                        "stop_sequence": Value::Null,
                        "usage": { "input_tokens": 0, "output_tokens": 0 }
                    }
                }),
            ));
            self.started = true;
        }
    }

    fn close_active_block(&mut self, out: &mut Vec<String>) {
        if let Some(active) = self.active_block_type.take() {
            let idx = match active {
                ActiveBlock::Thinking(i)
                | ActiveBlock::Text(i)
                | ActiveBlock::Tool { block_idx: i, .. } => i,
            };
            out.push(Self::sse(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": idx }),
            ));
        }
    }

    fn flush_tools(&mut self, out: &mut Vec<String>) {
        if matches!(self.active_block_type, Some(ActiveBlock::Tool { .. })) {
            self.close_active_block(out);
        }
        for qt in self.queued_tools.drain(..) {
            let block_idx = self.next_block_index;
            self.next_block_index += 1;
            out.push(Self::sse(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": block_idx,
                    "content_block": {
                        "type": "tool_use",
                        "id": qt.id,
                        "name": qt.name,
                        "input": {}
                    }
                }),
            ));
            if !qt.buffered_args.is_empty() {
                out.push(Self::sse(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "input_json_delta", "partial_json": qt.buffered_args }
                    }),
                ));
            }
            out.push(Self::sse(
                "content_block_stop",
                json!({ "type": "content_block_stop", "index": block_idx }),
            ));
        }
    }
}

impl StreamEncoder for AnthropicStreamEncoder {
    fn encode_event(&mut self, event: &StreamEvent) -> Vec<String> {
        let mut out = Vec::new();
        match event {
            StreamEvent::Start { id, model } => {
                if !id.is_empty() {
                    self.id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
                self.ensure_started(&mut out);
            }
            StreamEvent::ReasoningDelta { text } => {
                self.ensure_started(&mut out);
                let idx = match self.active_block_type {
                    Some(ActiveBlock::Thinking(i)) => i,
                    _ => {
                        self.flush_tools(&mut out);
                        self.close_active_block(&mut out);
                        let i = self.next_block_index;
                        self.next_block_index += 1;
                        self.active_block_type = Some(ActiveBlock::Thinking(i));
                        out.push(Self::sse(
                            "content_block_start",
                            json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": { "type": "thinking", "thinking": "" }
                            }),
                        ));
                        i
                    }
                };
                out.push(Self::sse(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": idx,
                        "delta": { "type": "thinking_delta", "thinking": text }
                    }),
                ));
            }
            StreamEvent::TextDelta { text } | StreamEvent::RefusalDelta { text } => {
                self.ensure_started(&mut out);
                let idx = match self.active_block_type {
                    Some(ActiveBlock::Text(i)) => i,
                    _ => {
                        self.flush_tools(&mut out);
                        self.close_active_block(&mut out);
                        let i = self.next_block_index;
                        self.next_block_index += 1;
                        self.active_block_type = Some(ActiveBlock::Text(i));
                        out.push(Self::sse(
                            "content_block_start",
                            json!({
                                "type": "content_block_start",
                                "index": i,
                                "content_block": { "type": "text", "text": "" }
                            }),
                        ));
                        i
                    }
                };
                out.push(Self::sse(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": idx,
                        "delta": { "type": "text_delta", "text": text }
                    }),
                ));
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_started(&mut out);
                if let Some(ActiveBlock::Tool { tool_idx, .. }) = self.active_block_type {
                    if tool_idx == *index {
                        return out;
                    }
                    if let Some(existing) =
                        self.queued_tools.iter_mut().find(|q| q.tool_idx == *index)
                    {
                        if existing.id.is_empty() {
                            existing.id = id.clone();
                        }
                        if existing.name.is_empty() {
                            existing.name = name.clone();
                        }
                    } else {
                        self.queued_tools.push(QueuedTool {
                            tool_idx: *index,
                            id: id.clone(),
                            name: name.clone(),
                            buffered_args: String::new(),
                        });
                    }
                    return out;
                }
                self.close_active_block(&mut out);
                let block_idx = self.next_block_index;
                self.next_block_index += 1;
                self.active_block_type = Some(ActiveBlock::Tool {
                    block_idx,
                    tool_idx: *index,
                });
                out.push(Self::sse(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": block_idx,
                        "content_block": {
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": {}
                        }
                    }),
                ));
            }
            StreamEvent::ToolCallDelta {
                index,
                arguments_delta,
            } => {
                self.ensure_started(&mut out);
                if let Some(ActiveBlock::Tool {
                    block_idx,
                    tool_idx,
                }) = self.active_block_type
                {
                    if tool_idx == *index {
                        out.push(Self::sse(
                            "content_block_delta",
                            json!({
                                "type": "content_block_delta",
                                "index": block_idx,
                                "delta": { "type": "input_json_delta", "partial_json": arguments_delta }
                            }),
                        ));
                    } else if let Some(qt) =
                        self.queued_tools.iter_mut().find(|q| q.tool_idx == *index)
                    {
                        qt.buffered_args.push_str(arguments_delta);
                    } else {
                        self.queued_tools.push(QueuedTool {
                            tool_idx: *index,
                            id: format!("call_{index}"),
                            name: String::new(),
                            buffered_args: arguments_delta.clone(),
                        });
                    }
                } else {
                    self.close_active_block(&mut out);
                    let block_idx = self.next_block_index;
                    self.next_block_index += 1;
                    self.active_block_type = Some(ActiveBlock::Tool {
                        block_idx,
                        tool_idx: *index,
                    });
                    out.push(Self::sse(
                        "content_block_start",
                        json!({
                            "type": "content_block_start",
                            "index": block_idx,
                            "content_block": {
                                "type": "tool_use",
                                "id": format!("call_{index}"),
                                "name": "",
                                "input": {}
                            }
                        }),
                    ));
                    out.push(Self::sse(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": block_idx,
                            "delta": { "type": "input_json_delta", "partial_json": arguments_delta }
                        }),
                    ));
                }
            }
            StreamEvent::Usage { usage } => {
                self.last_usage.merge_max(usage);
            }
            StreamEvent::Finish { reason } => {
                self.ensure_started(&mut out);
                self.flush_tools(&mut out);
                self.close_active_block(&mut out);
                let stop_reason = match reason {
                    FinishReason::Stop => "end_turn",
                    FinishReason::Length => "max_tokens",
                    FinishReason::ToolCalls => "tool_use",
                    FinishReason::ContentFilter => "refusal",
                    FinishReason::Error => "end_turn",
                };
                let wire_input_tokens = self
                    .last_usage
                    .input_tokens
                    .saturating_sub(self.last_usage.cached_input_tokens)
                    .saturating_sub(self.last_usage.cache_write_input_tokens);
                out.push(Self::sse(
                    "message_delta",
                    json!({
                        "type": "message_delta",
                        "delta": { "stop_reason": stop_reason, "stop_sequence": Value::Null },
                        "usage": {
                            "input_tokens": wire_input_tokens,
                            "output_tokens": self.last_usage.output_tokens,
                            "cache_read_input_tokens": self.last_usage.cached_input_tokens,
                            "cache_creation_input_tokens": self.last_usage.cache_write_input_tokens,
                        }
                    }),
                ));
                out.push(Self::sse("message_stop", json!({ "type": "message_stop" })));
                self.finished = true;
            }
            StreamEvent::KeepAlive { .. } => {
                out.push(Self::sse("ping", json!({ "type": "ping" })));
            }
            StreamEvent::Error { code, message } => {
                out.push(Self::sse(
                    "error",
                    json!({ "type": "error", "error": { "type": code, "message": message } }),
                ));
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<String> {
        if self.finished || !self.started {
            return Vec::new();
        }
        self.encode_event(&StreamEvent::Finish {
            reason: FinishReason::Stop,
        })
    }
}
