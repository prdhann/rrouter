use rrouter_core::{
    ApiFormat, AssembledResponse, ChatRequest, ContentPart, Fault, FinishReason, GatewayResult,
    GenerationOptions, ImageSource, Message, ReasoningConfig, ReasoningEffort, ResponseFormat,
    Role, StreamEvent, ToolChoice, ToolDefinition, Usage,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

use crate::openai_chat::{guess_file_mime, parse_data_or_url, parse_file_data};
use crate::sse::SseParser;
use crate::{StreamDecoder, StreamEncoder};

pub fn decode_request(body: &[u8]) -> GatewayResult<ChatRequest> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid OpenAI Responses JSON: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| Fault::bad_request("request body must be a JSON object"))?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut system = Vec::new();
    if let Some(inst) = obj.get("instructions").and_then(Value::as_str) {
        if !inst.is_empty() {
            system.push(inst.to_string());
        }
    }

    let mut messages = Vec::new();
    match obj.get("input") {
        Some(Value::String(s)) => {
            messages.push(Message::text(Role::User, s.clone()));
        }
        Some(Value::Array(items)) => {
            for item in items {
                let itype = item
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("message");
                match itype {
                    "reasoning" => {
                        let mut reasoning_parts = Vec::new();
                        if let Some(summary) = item.get("summary").and_then(Value::as_array) {
                            for s in summary {
                                if let Some(t) =
                                    s.as_str().or_else(|| s.get("text").and_then(Value::as_str))
                                {
                                    if !t.is_empty() {
                                        reasoning_parts.push(t.to_string());
                                    }
                                }
                            }
                        }
                        if let Some(content) = item.get("content").and_then(Value::as_array) {
                            for c in content {
                                if let Some(t) =
                                    c.as_str().or_else(|| c.get("text").and_then(Value::as_str))
                                {
                                    if !t.is_empty() {
                                        reasoning_parts.push(t.to_string());
                                    }
                                }
                            }
                        }
                        if !reasoning_parts.is_empty() {
                            let part = ContentPart::Reasoning {
                                text: reasoning_parts.join("\n"),
                                signature: item
                                    .get("encrypted_content")
                                    .and_then(Value::as_str)
                                    .map(str::to_string),
                            };
                            if let Some(last) = messages.last_mut() {
                                if last.role == Role::Assistant {
                                    last.content.push(part);
                                    continue;
                                }
                            }
                            messages.push(Message {
                                role: Role::Assistant,
                                content: vec![part],
                                name: None,
                            });
                        }
                    }
                    "function_call" => {
                        let id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let arguments = item
                            .get("arguments")
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string();
                        let part = ContentPart::ToolCall {
                            id,
                            name,
                            arguments,
                        };
                        if let Some(last) = messages.last_mut() {
                            if last.role == Role::Assistant {
                                last.content.push(part);
                                continue;
                            }
                        }
                        messages.push(Message {
                            role: Role::Assistant,
                            content: vec![part],
                            name: None,
                        });
                    }
                    "function_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let mut images = Vec::new();
                        let output = match item.get("output") {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Array(arr)) => {
                                let mut texts = Vec::new();
                                for p in arr {
                                    match p.get("type").and_then(Value::as_str).unwrap_or("") {
                                        "input_text" | "output_text" | "text" => {
                                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                                texts.push(t);
                                            }
                                        }
                                        "input_image" => {
                                            if let Some(url) =
                                                p.get("image_url").and_then(Value::as_str)
                                            {
                                                images.push(parse_data_or_url(url));
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                texts.join("\n")
                            }
                            _ => String::new(),
                        };
                        messages.push(Message {
                            role: Role::Tool,
                            content: vec![ContentPart::ToolResult {
                                tool_call_id: call_id,
                                name: None,
                                content: output,
                                is_error: false,
                                images,
                            }],
                            name: None,
                        });
                    }
                    _ => {
                        let role = match item.get("role").and_then(Value::as_str).unwrap_or("user")
                        {
                            "system" => Role::System,
                            "developer" => Role::Developer,
                            "assistant" => Role::Assistant,
                            _ => Role::User,
                        };
                        let mut parts = Vec::new();
                        match item.get("content") {
                            Some(Value::String(s)) => {
                                parts.push(ContentPart::Text { text: s.clone() });
                            }
                            Some(Value::Array(arr)) => {
                                for p in arr {
                                    match p.get("type").and_then(Value::as_str).unwrap_or("") {
                                        "input_text" | "output_text" | "text" => {
                                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                                parts.push(ContentPart::Text {
                                                    text: t.to_string(),
                                                });
                                            }
                                        }
                                        "input_image" => {
                                            if let Some(url) =
                                                p.get("image_url").and_then(Value::as_str)
                                            {
                                                parts.push(ContentPart::Image {
                                                    source: parse_data_or_url(url),
                                                    detail: p
                                                        .get("detail")
                                                        .and_then(Value::as_str)
                                                        .map(str::to_string),
                                                });
                                            }
                                        }
                                        "input_file" => {
                                            let filename = p
                                                .get("filename")
                                                .and_then(Value::as_str)
                                                .map(str::to_string);
                                            let file_id = p
                                                .get("file_id")
                                                .and_then(Value::as_str)
                                                .map(str::to_string);
                                            let (media_type, data, url) =
                                                match p.get("file_data").and_then(Value::as_str) {
                                                    Some(raw) => {
                                                        parse_file_data(raw, filename.as_deref())
                                                    }
                                                    None => (
                                                        guess_file_mime(filename.as_deref()),
                                                        None,
                                                        p.get("file_url")
                                                            .and_then(Value::as_str)
                                                            .map(str::to_string),
                                                    ),
                                                };
                                            parts.push(ContentPart::File {
                                                filename,
                                                media_type,
                                                data,
                                                url,
                                                file_id,
                                            });
                                        }
                                        "input_audio" => {
                                            if let Some(ia) = p.get("input_audio") {
                                                parts.push(ContentPart::Audio {
                                                    format: ia
                                                        .get("format")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("wav")
                                                        .to_string(),
                                                    data: ia
                                                        .get("data")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("")
                                                        .to_string(),
                                                });
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                        if matches!(role, Role::System | Role::Developer) {
                            let joined = parts
                                .iter()
                                .filter_map(|p| match p {
                                    ContentPart::Text { text } => Some(text.as_str()),
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            if !joined.is_empty() {
                                system.push(joined);
                            }
                        } else if !parts.is_empty() || itype == "message" {
                            messages.push(Message {
                                role,
                                content: parts,
                                name: None,
                            });
                        }
                    }
                }
            }
        }
        _ => {}
    }

    let mut tools = Vec::new();
    if let Some(arr) = obj.get("tools").and_then(Value::as_array) {
        for t in arr {
            if t.get("type").and_then(Value::as_str) == Some("function") {
                if let Some(name) = t.get("name").and_then(Value::as_str) {
                    tools.push(ToolDefinition {
                        name: name.to_string(),
                        description: t
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        parameters: t.get("parameters").cloned().unwrap_or_else(|| json!({})),
                        strict: t.get("strict").and_then(Value::as_bool),
                    });
                }
            }
        }
    }

    let tool_choice = obj.get("tool_choice").and_then(|tc| match tc {
        Value::String(s) => match s.as_str() {
            "auto" => Some(ToolChoice::Auto),
            "none" => Some(ToolChoice::None),
            "required" => Some(ToolChoice::Required),
            _ => None,
        },
        Value::Object(m) => m
            .get("name")
            .and_then(Value::as_str)
            .map(|n| ToolChoice::Named {
                name: n.to_string(),
            }),
        _ => None,
    });

    let reasoning = obj.get("reasoning").map(|r| ReasoningConfig {
        effort: r.get("effort").and_then(Value::as_str).map(|s| match s {
            "none" | "off" => ReasoningEffort::Off,
            "low" => ReasoningEffort::Low,
            "high" => ReasoningEffort::High,
            _ => ReasoningEffort::Medium,
        }),
        budget_tokens: None,
        summary: r.get("summary").map(|v| !v.is_null()),
    });

    let response_format = obj.get("text").and_then(|t| t.get("format")).and_then(|f| {
        let typ = f.get("type").and_then(Value::as_str)?;
        match typ {
            "text" => Some(ResponseFormat::Text),
            "json_object" => Some(ResponseFormat::JsonObject),
            "json_schema" => Some(ResponseFormat::JsonSchema {
                name: f
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("schema")
                    .to_string(),
                description: f
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                schema: f.get("schema").cloned().unwrap_or_else(|| json!({})),
                strict: f.get("strict").and_then(Value::as_bool),
            }),
            _ => None,
        }
    });

    let options = GenerationOptions {
        max_output_tokens: obj.get("max_output_tokens").and_then(Value::as_u64),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        tool_choice,
        parallel_tool_calls: obj.get("parallel_tool_calls").and_then(Value::as_bool),
        reasoning,
        response_format,
        ..GenerationOptions::default()
    };

    Ok(ChatRequest {
        model,
        system,
        messages,
        tools,
        options,
        stream: obj.get("stream").and_then(Value::as_bool).unwrap_or(false),
        previous_response_id: obj
            .get("previous_response_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        store: obj.get("store").and_then(Value::as_bool),
        user: obj.get("user").and_then(Value::as_str).map(str::to_string),
        extra: Map::new(),
        source_format: Some(ApiFormat::OpenAiResponses),
    })
}

pub fn encode_request(req: &ChatRequest) -> GatewayResult<Value> {
    let mut obj = Map::new();
    obj.insert("model".into(), json!(req.model));
    if !req.system.is_empty() {
        obj.insert("instructions".into(), json!(req.system.join("\n\n")));
    }

    let mut input = Vec::new();
    for m in &req.messages {
        let mut content_parts = Vec::new();
        for p in &m.content {
            match p {
                ContentPart::Text { text } => {
                    let t = if m.role == Role::Assistant {
                        "output_text"
                    } else {
                        "input_text"
                    };
                    content_parts.push(json!({ "type": t, "text": text }));
                }
                ContentPart::Image { source, detail } => {
                    let url = match source {
                        ImageSource::Url { url } => url.clone(),
                        ImageSource::Base64 { media_type, data } => {
                            format!("data:{media_type};base64,{data}")
                        }
                    };
                    let mut im = Map::new();
                    im.insert("type".into(), json!("input_image"));
                    im.insert("image_url".into(), json!(url));
                    if let Some(d) = detail {
                        im.insert("detail".into(), json!(d));
                    }
                    content_parts.push(Value::Object(im));
                }
                ContentPart::Audio { .. } => {
                    return Err(Fault::bad_request(
                        "OpenAI Responses API does not support input_audio content parts",
                    ));
                }
                ContentPart::File {
                    filename,
                    media_type,
                    data,
                    url,
                    file_id,
                } => {
                    let mut fm = Map::new();
                    fm.insert("type".into(), json!("input_file"));
                    if let Some(name) = filename {
                        fm.insert("filename".into(), json!(name));
                    }
                    if let Some(d) = data {
                        fm.insert(
                            "file_data".into(),
                            json!(format!("data:{media_type};base64,{d}")),
                        );
                    } else if let Some(u) = url {
                        fm.insert("file_url".into(), json!(u));
                    } else if let Some(fid) = file_id {
                        fm.insert("file_id".into(), json!(fid));
                    }
                    content_parts.push(Value::Object(fm));
                }
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    if !content_parts.is_empty() {
                        let role = match m.role {
                            Role::Assistant => "assistant",
                            _ => "user",
                        };
                        input.push(json!({
                            "type": "message",
                            "role": role,
                            "content": std::mem::take(&mut content_parts),
                        }));
                    }
                    input.push(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": arguments,
                    }));
                }
                ContentPart::ToolResult {
                    tool_call_id,
                    content,
                    images,
                    ..
                } => {
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": tool_call_id,
                        "output": content,
                    }));
                    for source in images {
                        let url = match source {
                            ImageSource::Url { url } => url.clone(),
                            ImageSource::Base64 { media_type, data } => {
                                format!("data:{media_type};base64,{data}")
                            }
                        };
                        content_parts.push(json!({
                            "type": "input_image",
                            "image_url": url,
                        }));
                    }
                }
                _ => {}
            }
        }
        if !content_parts.is_empty() {
            let role = match m.role {
                Role::Assistant => "assistant",
                _ => "user",
            };
            input.push(json!({
                "type": "message",
                "role": role,
                "content": content_parts,
            }));
        }
    }
    obj.insert("input".into(), Value::Array(input));

    if !req.tools.is_empty() {
        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut m = Map::new();
                m.insert("type".into(), json!("function"));
                m.insert("name".into(), json!(t.name));
                if let Some(ref d) = t.description {
                    m.insert("description".into(), json!(d));
                }
                m.insert("parameters".into(), t.parameters.clone());
                Value::Object(m)
            })
            .collect();
        obj.insert("tools".into(), Value::Array(tools_json));
    }

    if let Some(ref tc) = req.options.tool_choice {
        let val = match tc {
            ToolChoice::Auto => json!("auto"),
            ToolChoice::None => json!("none"),
            ToolChoice::Required => json!("required"),
            ToolChoice::Named { name } => json!({ "type": "function", "name": name }),
        };
        obj.insert("tool_choice".into(), val);
    }
    if let Some(v) = req.options.parallel_tool_calls {
        obj.insert("parallel_tool_calls".into(), json!(v));
    }
    if let Some(ref r) = req.options.reasoning {
        let effort = r.effort.or_else(|| {
            r.budget_tokens.map(|b| match b {
                0 => ReasoningEffort::Off,
                1..=2048 => ReasoningEffort::Low,
                2049..=8192 => ReasoningEffort::Medium,
                _ => ReasoningEffort::High,
            })
        });
        let mut rm = Map::new();
        if let Some(eff) = effort {
            let s = match eff {
                ReasoningEffort::Off => "none",
                ReasoningEffort::Low => "low",
                ReasoningEffort::Medium => "medium",
                ReasoningEffort::High => "high",
            };
            rm.insert("effort".into(), json!(s));
        }
        if r.summary == Some(true) {
            rm.insert("summary".into(), json!("auto"));
        }
        if !rm.is_empty() {
            obj.insert("reasoning".into(), Value::Object(rm));
        }
    }
    if let Some(ref rf) = req.options.response_format {
        let fmt = match rf {
            ResponseFormat::Text => json!({ "type": "text" }),
            ResponseFormat::JsonObject => json!({ "type": "json_object" }),
            ResponseFormat::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => {
                let mut f = Map::new();
                f.insert("type".into(), json!("json_schema"));
                f.insert("name".into(), json!(name));
                if let Some(d) = description {
                    f.insert("description".into(), json!(d));
                }
                f.insert("schema".into(), schema.clone());
                if let Some(s) = strict {
                    f.insert("strict".into(), json!(s));
                }
                Value::Object(f)
            }
        };
        obj.insert("text".into(), json!({ "format": fmt }));
    }
    if let Some(ref u) = req.user {
        obj.insert("user".into(), json!(u));
    }

    if let Some(v) = req.options.max_output_tokens {
        obj.insert("max_output_tokens".into(), json!(v));
    }
    if let Some(v) = req.options.temperature {
        obj.insert("temperature".into(), json!(v));
    }
    if let Some(v) = req.options.top_p {
        obj.insert("top_p".into(), json!(v));
    }
    if req.stream {
        obj.insert("stream".into(), json!(true));
    }

    Ok(Value::Object(obj))
}

pub fn decode_response(body: &[u8]) -> GatewayResult<AssembledResponse> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::provider_network(format!("invalid Responses API JSON: {e}")))?;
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
    if let Some(items) = v.get("output").and_then(Value::as_array) {
        for item in items {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "reasoning" => {
                    if let Some(sum) = item.get("summary").and_then(Value::as_array) {
                        for s in sum {
                            if let Some(t) = s.get("text").and_then(Value::as_str) {
                                events.push(StreamEvent::ReasoningDelta {
                                    text: t.to_string(),
                                });
                            }
                        }
                    }
                }
                "message" => {
                    if let Some(content) = item.get("content").and_then(Value::as_array) {
                        for c in content {
                            if c.get("type").and_then(Value::as_str) == Some("refusal") {
                                if let Some(t) = c
                                    .get("refusal")
                                    .or_else(|| c.get("text"))
                                    .and_then(Value::as_str)
                                {
                                    if !t.is_empty() {
                                        events.push(StreamEvent::RefusalDelta {
                                            text: t.to_string(),
                                        });
                                    }
                                }
                            } else if let Some(t) = c.get("text").and_then(Value::as_str) {
                                events.push(StreamEvent::TextDelta {
                                    text: t.to_string(),
                                });
                            }
                        }
                    }
                }
                "function_call" => {
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = item
                        .get("arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string();
                    if !args.trim().is_empty() {
                        serde_json::from_str::<Value>(&args).map_err(|e| {
                            Fault::provider_network(format!(
                                "invalid JSON in upstream tool call arguments for `{name}`: {e}"
                            ))
                        })?;
                    }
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

    if let Some(u) = parse_responses_usage(v.get("usage")) {
        events.push(StreamEvent::Usage { usage: u });
    }
    let reason = if tool_idx > 0 {
        FinishReason::ToolCalls
    } else if v.get("status").and_then(Value::as_str) == Some("incomplete") {
        FinishReason::Length
    } else {
        FinishReason::Stop
    };
    events.push(StreamEvent::Finish { reason });
    Ok(AssembledResponse::from_events(&events))
}

pub fn encode_response(resp: &AssembledResponse) -> Value {
    let id = if resp.id.is_empty() {
        format!("resp_{}", uuid::Uuid::new_v4().simple())
    } else {
        resp.id.clone()
    };

    let mut output = Vec::new();
    if !resp.reasoning.is_empty() {
        output.push(json!({
            "type": "reasoning",
            "id": format!("rs_{}", uuid::Uuid::new_v4().simple()),
            "summary": [{ "type": "summary_text", "text": resp.reasoning }],
        }));
    }
    if !resp.text.is_empty() || !resp.refusal.is_empty() {
        let mut msg_content = Vec::new();
        if !resp.text.is_empty() {
            msg_content
                .push(json!({ "type": "output_text", "text": resp.text, "annotations": [] }));
        }
        if !resp.refusal.is_empty() {
            msg_content.push(json!({ "type": "refusal", "refusal": resp.refusal }));
        }
        output.push(json!({
            "type": "message",
            "id": format!("msg_{}", uuid::Uuid::new_v4().simple()),
            "status": "completed",
            "role": "assistant",
            "content": msg_content,
        }));
    }
    for tc in &resp.tool_calls {
        output.push(json!({
            "type": "function_call",
            "id": format!("fc_{}", tc.index),
            "call_id": tc.id,
            "name": tc.name,
            "arguments": tc.arguments,
            "status": "completed",
        }));
    }

    let status = match resp.finish_reason {
        Some(FinishReason::Length) => "incomplete",
        Some(FinishReason::Error) => "failed",
        _ => "completed",
    };

    let usage = resp.usage.unwrap_or_default();
    json!({
        "id": id,
        "object": "response",
        "status": status,
        "model": resp.model,
        "output": output,
        "output_text": resp.text,
        "usage": {
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
            "total_tokens": usage.total_tokens(),
            "input_tokens_details": { "cached_tokens": usage.cached_input_tokens },
            "output_tokens_details": { "reasoning_tokens": usage.reasoning_tokens },
        }
    })
}

fn parse_responses_usage(val: Option<&Value>) -> Option<Usage> {
    let u = val?.as_object()?;
    Some(Usage {
        input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
        output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
        cached_input_tokens: u
            .get("input_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write_input_tokens: 0,
        reasoning_tokens: u
            .get("output_tokens_details")
            .and_then(|d| d.get("reasoning_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
    })
}

#[derive(Debug, Default)]
pub struct ResponsesStreamDecoder {
    sse: SseParser,
    item_to_tool: HashMap<String, usize>,
    next_tool_idx: usize,
}

impl StreamDecoder for ResponsesStreamDecoder {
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

impl ResponsesStreamDecoder {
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
        let ev = event
            .as_deref()
            .or_else(|| v.get("type").and_then(Value::as_str))
            .unwrap_or("");
        match ev {
            "response.created" => {
                if let Some(r) = v.get("response") {
                    out.push(StreamEvent::Start {
                        id: r
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        model: r
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
            "response.output_text.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(StreamEvent::TextDelta {
                        text: d.to_string(),
                    });
                }
            }
            "response.refusal.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(StreamEvent::RefusalDelta {
                        text: d.to_string(),
                    });
                }
            }
            "response.reasoning_summary_text.delta" => {
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(StreamEvent::ReasoningDelta {
                        text: d.to_string(),
                    });
                }
            }
            "response.output_item.added" => {
                if let Some(item) = v.get("item") {
                    if item.get("type").and_then(Value::as_str) == Some("function_call") {
                        let idx = self.next_tool_idx;
                        self.next_tool_idx += 1;
                        let item_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let call_id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .unwrap_or(&item_id)
                            .to_string();
                        self.item_to_tool.insert(item_id, idx);
                        out.push(StreamEvent::ToolCallStart {
                            index: idx,
                            id: call_id,
                            name: item
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                        });
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let item_id = v.get("item_id").and_then(Value::as_str).unwrap_or("");
                let idx = self.item_to_tool.get(item_id).copied().unwrap_or(0);
                if let Some(d) = v.get("delta").and_then(Value::as_str) {
                    out.push(StreamEvent::ToolCallDelta {
                        index: idx,
                        arguments_delta: d.to_string(),
                    });
                }
            }
            "response.completed" => {
                if let Some(r) = v.get("response") {
                    if let Some(u) = parse_responses_usage(r.get("usage")) {
                        out.push(StreamEvent::Usage { usage: u });
                    }
                }
                out.push(StreamEvent::Finish {
                    reason: if self.next_tool_idx > 0 {
                        FinishReason::ToolCalls
                    } else {
                        FinishReason::Stop
                    },
                });
            }
            "response.incomplete" => {
                out.push(StreamEvent::Finish {
                    reason: FinishReason::Length,
                });
            }
            "response.failed" | "error" => {
                let message = v
                    .pointer("/response/error/message")
                    .or_else(|| v.pointer("/error/message"))
                    .or_else(|| v.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error")
                    .to_string();
                out.push(StreamEvent::Error {
                    code: "upstream_stream_error".into(),
                    message,
                });
            }
            _ => {}
        }
    }
}

#[derive(Debug, Default)]
pub struct ResponsesStreamEncoder {
    assembled: AssembledResponse,
    started: bool,
    finished: bool,
}

impl ResponsesStreamEncoder {
    fn sse(event: &str, data: Value) -> String {
        format!("event: {event}\ndata: {data}\n\n")
    }
}

impl StreamEncoder for ResponsesStreamEncoder {
    fn encode_event(&mut self, event: &StreamEvent) -> Vec<String> {
        self.assembled.apply(event);
        let mut out = Vec::new();
        match event {
            StreamEvent::Start { id, model } => {
                if self.assembled.id.is_empty() {
                    self.assembled.id = if id.is_empty() {
                        format!("resp_{}", uuid::Uuid::new_v4().simple())
                    } else {
                        id.clone()
                    };
                }
                if !self.started {
                    self.started = true;
                    out.push(Self::sse(
                        "response.created",
                        json!({
                            "type": "response.created",
                            "response": {
                                "id": self.assembled.id,
                                "object": "response",
                                "status": "in_progress",
                                "model": model,
                                "output": [],
                            }
                        }),
                    ));
                }
            }
            StreamEvent::TextDelta { text } => {
                out.push(Self::sse(
                    "response.output_text.delta",
                    json!({ "type": "response.output_text.delta", "delta": text }),
                ));
            }
            StreamEvent::RefusalDelta { text } => {
                out.push(Self::sse(
                    "response.refusal.delta",
                    json!({ "type": "response.refusal.delta", "delta": text }),
                ));
            }
            StreamEvent::ReasoningDelta { text } => {
                out.push(Self::sse(
                    "response.reasoning_summary_text.delta",
                    json!({ "type": "response.reasoning_summary_text.delta", "delta": text }),
                ));
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                out.push(Self::sse(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "item": {
                            "type": "function_call",
                            "id": format!("fc_{index}"),
                            "call_id": id,
                            "name": name,
                            "arguments": "",
                        }
                    }),
                ));
            }
            StreamEvent::ToolCallDelta {
                index,
                arguments_delta,
            } => {
                out.push(Self::sse(
                    "response.function_call_arguments.delta",
                    json!({
                        "type": "response.function_call_arguments.delta",
                        "item_id": format!("fc_{index}"),
                        "delta": arguments_delta,
                    }),
                ));
            }
            StreamEvent::Usage { .. } => {}
            StreamEvent::Finish { .. } => {
                if !self.finished {
                    self.finished = true;
                    out.push(Self::sse(
                        "response.completed",
                        json!({
                            "type": "response.completed",
                            "response": encode_response(&self.assembled),
                        }),
                    ));
                }
            }
            StreamEvent::KeepAlive { comment } => {
                out.push(format!(
                    ": {}\n\n",
                    if comment.is_empty() {
                        "keepalive"
                    } else {
                        comment
                    }
                ));
            }
            StreamEvent::Error { code, message } => {
                out.push(Self::sse(
                    "error",
                    json!({ "type": "error", "code": code, "message": message }),
                ));
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<String> {
        if self.finished {
            return Vec::new();
        }
        self.encode_event(&StreamEvent::Finish {
            reason: FinishReason::Stop,
        })
    }
}
