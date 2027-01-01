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
    "messages",
    "tools",
    "tool_choice",
    "parallel_tool_calls",
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "n",
    "seed",
    "presence_penalty",
    "frequency_penalty",
    "stop",
    "stream",
    "stream_options",
    "response_format",
    "reasoning_effort",
    "user",
];

pub fn decode_request(body: &[u8]) -> GatewayResult<ChatRequest> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid OpenAI Chat JSON: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| Fault::bad_request("request body must be a JSON object"))?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut system = Vec::new();
    let mut messages = Vec::new();
    if let Some(arr) = obj.get("messages").and_then(Value::as_array) {
        for item in arr {
            let role_str = item.get("role").and_then(Value::as_str).unwrap_or("user");
            let role = match role_str {
                "system" => Role::System,
                "developer" => Role::Developer,
                "assistant" => Role::Assistant,
                "tool" => Role::Tool,
                _ => Role::User,
            };

            let mut parts = Vec::new();
            if role == Role::Tool {
                let tool_call_id = item
                    .get("tool_call_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = item.get("name").and_then(Value::as_str).map(str::to_string);
                let (content, images) = extract_tool_content_and_images(item.get("content"));
                parts.push(ContentPart::ToolResult {
                    tool_call_id,
                    name,
                    content,
                    is_error: false,
                    images,
                });
            } else {
                if let Some(rc) = extract_reasoning_text(item) {
                    parts.push(ContentPart::Reasoning {
                        text: rc.to_string(),
                        signature: None,
                    });
                }
                if let Some(content) = item.get("content") {
                    decode_content_parts(content, &mut parts);
                }
                if let Some(refusal) = item.get("refusal").and_then(Value::as_str) {
                    if !refusal.is_empty() {
                        parts.push(ContentPart::Text {
                            text: refusal.to_string(),
                        });
                    }
                }
                if let Some(tcs) = item.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let id = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let func = tc.get("function");
                        let name = func
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let arguments = func
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_string();
                        parts.push(ContentPart::ToolCall {
                            id,
                            name,
                            arguments,
                        });
                    }
                }
            }

            if matches!(role, Role::System | Role::Developer) {
                let text = parts
                    .iter()
                    .filter_map(|p| match p {
                        ContentPart::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    system.push(text);
                }
            } else {
                messages.push(Message {
                    role,
                    content: parts,
                    name: item.get("name").and_then(Value::as_str).map(str::to_string),
                });
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(arr) = obj.get("tools").and_then(Value::as_array) {
        for t in arr {
            if let Some(func) = t.get("function") {
                if let Some(name) = func.get("name").and_then(Value::as_str) {
                    tools.push(ToolDefinition {
                        name: name.to_string(),
                        description: func
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        parameters: func.get("parameters").cloned().unwrap_or_else(|| json!({})),
                        strict: func.get("strict").and_then(Value::as_bool),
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
            .get("function")
            .and_then(|f| f.get("name"))
            .and_then(Value::as_str)
            .map(|n| ToolChoice::Named {
                name: n.to_string(),
            }),
        _ => None,
    });

    let stop = match obj.get("stop") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };

    let reasoning = obj
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .map(|s| ReasoningConfig {
            effort: Some(match s {
                "none" | "off" => ReasoningEffort::Off,
                "low" => ReasoningEffort::Low,
                "high" => ReasoningEffort::High,
                _ => ReasoningEffort::Medium,
            }),
            budget_tokens: None,
            summary: None,
        });

    let response_format = obj.get("response_format").and_then(|rf| {
        let typ = rf.get("type").and_then(Value::as_str)?;
        match typ {
            "text" => Some(ResponseFormat::Text),
            "json_object" => Some(ResponseFormat::JsonObject),
            "json_schema" => {
                let js = rf.get("json_schema")?;
                Some(ResponseFormat::JsonSchema {
                    name: js
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("schema")
                        .to_string(),
                    description: js
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    schema: js.get("schema").cloned().unwrap_or_else(|| json!({})),
                    strict: js.get("strict").and_then(Value::as_bool),
                })
            }
            _ => None,
        }
    });

    let options = GenerationOptions {
        max_output_tokens: obj
            .get("max_completion_tokens")
            .or_else(|| obj.get("max_tokens"))
            .and_then(Value::as_u64),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: None,
        n: obj.get("n").and_then(Value::as_u64).map(|v| v as u32),
        seed: obj.get("seed").and_then(Value::as_i64),
        presence_penalty: obj.get("presence_penalty").and_then(Value::as_f64),
        frequency_penalty: obj.get("frequency_penalty").and_then(Value::as_f64),
        stop,
        tool_choice,
        parallel_tool_calls: obj.get("parallel_tool_calls").and_then(Value::as_bool),
        reasoning,
        response_format,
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
        user: obj.get("user").and_then(Value::as_str).map(str::to_string),
        extra,
        source_format: Some(ApiFormat::OpenAiChat),
    })
}

fn extract_tool_content_and_images(val: Option<&Value>) -> (String, Vec<ImageSource>) {
    match val {
        Some(Value::String(s)) => (s.clone(), Vec::new()),
        Some(Value::Array(arr)) => {
            let mut texts = Vec::new();
            let mut images = Vec::new();
            for p in arr {
                if p.get("type").and_then(Value::as_str) == Some("image_url") {
                    if let Some(url) = p
                        .get("image_url")
                        .and_then(|iu| iu.get("url"))
                        .and_then(Value::as_str)
                    {
                        images.push(parse_data_or_url(url));
                    }
                } else if let Some(t) = p.get("text").and_then(Value::as_str) {
                    texts.push(t);
                }
            }
            (texts.join("\n"), images)
        }
        _ => (String::new(), Vec::new()),
    }
}

fn decode_content_parts(content: &Value, out: &mut Vec<ContentPart>) {
    match content {
        Value::String(s) => {
            if !s.is_empty() {
                out.push(ContentPart::Text { text: s.clone() });
            }
        }
        Value::Array(arr) => {
            for item in arr {
                let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
                match typ {
                    "text" => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            out.push(ContentPart::Text {
                                text: t.to_string(),
                            });
                        }
                    }
                    "image_url" => {
                        if let Some(iu) = item.get("image_url") {
                            let url = iu.get("url").and_then(Value::as_str).unwrap_or("");
                            let detail =
                                iu.get("detail").and_then(Value::as_str).map(str::to_string);
                            let source = parse_data_or_url(url);
                            out.push(ContentPart::Image { source, detail });
                        }
                    }
                    "input_audio" => {
                        if let Some(ia) = item.get("input_audio") {
                            let data = ia
                                .get("data")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let format = ia
                                .get("format")
                                .and_then(Value::as_str)
                                .unwrap_or("wav")
                                .to_string();
                            out.push(ContentPart::Audio { format, data });
                        }
                    }
                    "file" => {
                        if let Some(f) = item.get("file") {
                            let filename = f
                                .get("filename")
                                .and_then(Value::as_str)
                                .map(str::to_string);
                            let file_id =
                                f.get("file_id").and_then(Value::as_str).map(str::to_string);
                            let (media_type, data, url) =
                                match f.get("file_data").and_then(Value::as_str) {
                                    Some(raw) => parse_file_data(raw, filename.as_deref()),
                                    None => (
                                        guess_file_mime(filename.as_deref()),
                                        None,
                                        f.get("file_url")
                                            .and_then(Value::as_str)
                                            .map(str::to_string),
                                    ),
                                };
                            out.push(ContentPart::File {
                                filename,
                                media_type,
                                data,
                                url,
                                file_id,
                            });
                        }
                    }
                    _ => {
                        out.push(ContentPart::Native {
                            format: ApiFormat::OpenAiChat,
                            value: item.clone(),
                        });
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn parse_data_or_url(url: &str) -> ImageSource {
    if let Some(rest) = url.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(";base64,") {
            return ImageSource::Base64 {
                media_type: meta.to_string(),
                data: data.to_string(),
            };
        }
    }
    ImageSource::Url {
        url: url.to_string(),
    }
}

pub(crate) fn guess_file_mime(filename: Option<&str>) -> String {
    let lower = filename.unwrap_or("").to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        "application/pdf".to_string()
    } else if lower.ends_with(".txt") {
        "text/plain".to_string()
    } else if lower.ends_with(".json") {
        "application/json".to_string()
    } else if lower.ends_with(".csv") {
        "text/csv".to_string()
    } else {
        "application/octet-stream".to_string()
    }
}

pub(crate) fn parse_file_data(
    raw: &str,
    filename: Option<&str>,
) -> (String, Option<String>, Option<String>) {
    if let Some(rest) = raw.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(";base64,") {
            return (meta.to_string(), Some(data.to_string()), None);
        }
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return (guess_file_mime(filename), None, Some(raw.to_string()));
    }
    (guess_file_mime(filename), Some(raw.to_string()), None)
}

pub(crate) fn audio_format_to_mime(fmt: &str) -> String {
    if fmt.contains('/') {
        return fmt.to_string();
    }
    match fmt.to_ascii_lowercase().as_str() {
        "wav" => "audio/wav".to_string(),
        "mp3" => "audio/mp3".to_string(),
        "ogg" => "audio/ogg".to_string(),
        "flac" => "audio/flac".to_string(),
        "m4a" | "mp4" => "audio/mp4".to_string(),
        "webm" => "audio/webm".to_string(),
        "aac" => "audio/aac".to_string(),
        other => format!("audio/{other}"),
    }
}

pub(crate) fn mime_to_audio_format(mime: &str) -> String {
    let lower = mime.to_ascii_lowercase();
    match lower.as_str() {
        "audio/mpeg" | "audio/mp3" => "mp3".to_string(),
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav".to_string(),
        _ => lower.strip_prefix("audio/").unwrap_or("wav").to_string(),
    }
}

pub fn encode_request(req: &ChatRequest) -> GatewayResult<Value> {
    let mut obj = Map::new();
    if req.source_format == Some(ApiFormat::OpenAiChat) {
        for (k, v) in &req.extra {
            obj.insert(k.clone(), v.clone());
        }
    }
    obj.insert("model".into(), Value::String(req.model.clone()));

    let mut msgs = Vec::new();
    for sys in &req.system {
        msgs.push(json!({ "role": "system", "content": sys }));
    }

    for m in &req.messages {
        let mut tool_result_count = 0usize;
        let mut tool_result_images: Vec<&ImageSource> = Vec::new();
        for part in &m.content {
            if let ContentPart::ToolResult {
                tool_call_id,
                name,
                content,
                images,
                ..
            } = part
            {
                tool_result_count += 1;
                tool_result_images.extend(images.iter());
                let mut tm = Map::new();
                tm.insert("role".into(), json!("tool"));
                tm.insert("tool_call_id".into(), json!(tool_call_id));
                tm.insert("content".into(), json!(content));
                if let Some(n) = name {
                    tm.insert("name".into(), json!(n));
                }
                msgs.push(Value::Object(tm));
            }
        }

        if tool_result_count > 0 && tool_result_count == m.content.len() {
            if !tool_result_images.is_empty() {
                let img_parts: Vec<Value> = tool_result_images
                    .iter()
                    .map(|source| {
                        let url = match source {
                            ImageSource::Url { url } => url.clone(),
                            ImageSource::Base64 { media_type, data } => {
                                format!("data:{media_type};base64,{data}")
                            }
                        };
                        json!({ "type": "image_url", "image_url": { "url": url } })
                    })
                    .collect();
                msgs.push(json!({ "role": "user", "content": img_parts }));
            }
            continue;
        }

        let role = match m.role {
            Role::System => "system",
            Role::Developer => "developer",
            Role::Assistant => "assistant",
            Role::Tool if tool_result_count > 0 => "user",
            Role::Tool => "tool",
            Role::User => "user",
        };
        let mut msg_obj = Map::new();
        msg_obj.insert("role".into(), json!(role));
        if let Some(ref n) = m.name {
            msg_obj.insert("name".into(), json!(n));
        }

        let mut tool_calls = Vec::new();
        let mut content_parts = Vec::new();
        let mut reasoning_buf = String::new();
        let mut has_non_text = false;

        for source in &tool_result_images {
            has_non_text = true;
            let url = match source {
                ImageSource::Url { url } => url.clone(),
                ImageSource::Base64 { media_type, data } => {
                    format!("data:{media_type};base64,{data}")
                }
            };
            content_parts.push(json!({ "type": "image_url", "image_url": { "url": url } }));
        }

        for part in &m.content {
            match part {
                ContentPart::Text { text } => {
                    content_parts.push(json!({ "type": "text", "text": text }));
                }
                ContentPart::Image { source, detail } => {
                    has_non_text = true;
                    let url = match source {
                        ImageSource::Url { url } => url.clone(),
                        ImageSource::Base64 { media_type, data } => {
                            format!("data:{media_type};base64,{data}")
                        }
                    };
                    let mut iu = Map::new();
                    iu.insert("url".into(), json!(url));
                    if let Some(d) = detail {
                        iu.insert("detail".into(), json!(d));
                    }
                    content_parts
                        .push(json!({ "type": "image_url", "image_url": Value::Object(iu) }));
                }
                ContentPart::Audio { format, data } => {
                    has_non_text = true;
                    content_parts.push(json!({
                        "type": "input_audio",
                        "input_audio": {
                            "data": data,
                            "format": format,
                        }
                    }));
                }
                ContentPart::File {
                    filename,
                    media_type,
                    data,
                    url,
                    file_id,
                } => {
                    has_non_text = true;
                    let mut f = Map::new();
                    if let Some(name) = filename {
                        f.insert("filename".into(), json!(name));
                    }
                    if let Some(d) = data {
                        f.insert(
                            "file_data".into(),
                            json!(format!("data:{media_type};base64,{d}")),
                        );
                    } else if let Some(fid) = file_id {
                        f.insert("file_id".into(), json!(fid));
                    } else if let Some(u) = url {
                        return Err(Fault::bad_request(format!(
                            "OpenAI Chat file parts require inline base64 data or file_id (cannot pass URL `{u}`)"
                        )));
                    }
                    content_parts.push(json!({ "type": "file", "file": Value::Object(f) }));
                }
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    tool_calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": arguments,
                        }
                    }));
                }
                ContentPart::Reasoning { text, .. } => {
                    reasoning_buf.push_str(text);
                }
                ContentPart::Native { format, value } if *format == ApiFormat::OpenAiChat => {
                    has_non_text = true;
                    content_parts.push(value.clone());
                }
                ContentPart::ToolResult { .. } | ContentPart::Native { .. } => {}
            }
        }

        if !has_non_text && content_parts.len() == 1 {
            if let Some(t) = content_parts[0].get("text").and_then(Value::as_str) {
                msg_obj.insert("content".into(), json!(t));
            }
        } else if !content_parts.is_empty() {
            msg_obj.insert("content".into(), Value::Array(content_parts));
        } else if tool_calls.is_empty() {
            msg_obj.insert("content".into(), json!(""));
        } else {
            msg_obj.insert("content".into(), Value::Null);
        }

        if !reasoning_buf.is_empty() {
            msg_obj.insert("reasoning_content".into(), json!(reasoning_buf));
        }
        if !tool_calls.is_empty() {
            msg_obj.insert("tool_calls".into(), Value::Array(tool_calls));
        }

        msgs.push(Value::Object(msg_obj));
    }
    obj.insert("messages".into(), Value::Array(msgs));

    if !req.tools.is_empty() {
        let tools_json: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut f = Map::new();
                f.insert("name".into(), json!(t.name));
                if let Some(ref d) = t.description {
                    f.insert("description".into(), json!(d));
                }
                f.insert("parameters".into(), t.parameters.clone());
                if let Some(s) = t.strict {
                    f.insert("strict".into(), json!(s));
                }
                json!({ "type": "function", "function": Value::Object(f) })
            })
            .collect();
        obj.insert("tools".into(), Value::Array(tools_json));
    }

    if let Some(ref tc) = req.options.tool_choice {
        let val = match tc {
            ToolChoice::Auto => json!("auto"),
            ToolChoice::None => json!("none"),
            ToolChoice::Required => json!("required"),
            ToolChoice::Named { name } => {
                json!({ "type": "function", "function": { "name": name } })
            }
        };
        obj.insert("tool_choice".into(), val);
    }

    if let Some(v) = req.options.max_output_tokens {
        obj.insert("max_tokens".into(), json!(v));
    }
    if let Some(v) = req.options.temperature {
        obj.insert("temperature".into(), json!(v));
    }
    if let Some(v) = req.options.top_p {
        obj.insert("top_p".into(), json!(v));
    }
    if let Some(v) = req.options.n {
        obj.insert("n".into(), json!(v));
    }
    if let Some(v) = req.options.seed {
        obj.insert("seed".into(), json!(v));
    }
    if let Some(v) = req.options.presence_penalty {
        obj.insert("presence_penalty".into(), json!(v));
    }
    if let Some(v) = req.options.frequency_penalty {
        obj.insert("frequency_penalty".into(), json!(v));
    }
    if !req.options.stop.is_empty() {
        obj.insert("stop".into(), json!(req.options.stop));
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
        if let Some(effort) = effort {
            let s = match effort {
                ReasoningEffort::Off => "none",
                ReasoningEffort::Low => "low",
                ReasoningEffort::Medium => "medium",
                ReasoningEffort::High => "high",
            };
            obj.insert("reasoning_effort".into(), json!(s));
        }
    }
    if let Some(ref rf) = req.options.response_format {
        let val = match rf {
            ResponseFormat::Text => json!({ "type": "text" }),
            ResponseFormat::JsonObject => json!({ "type": "json_object" }),
            ResponseFormat::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => {
                let mut js = Map::new();
                js.insert("name".into(), json!(name));
                if let Some(d) = description {
                    js.insert("description".into(), json!(d));
                }
                js.insert("schema".into(), schema.clone());
                if let Some(s) = strict {
                    js.insert("strict".into(), json!(s));
                }
                json!({ "type": "json_schema", "json_schema": Value::Object(js) })
            }
        };
        obj.insert("response_format".into(), val);
    }
    if let Some(ref u) = req.user {
        obj.insert("user".into(), json!(u));
    }

    obj.insert("stream".into(), json!(req.stream));
    if req.stream {
        obj.insert("stream_options".into(), json!({ "include_usage": true }));
    }

    Ok(Value::Object(obj))
}

pub fn decode_response(body: &[u8]) -> GatewayResult<AssembledResponse> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::provider_network(format!("invalid OpenAI response JSON: {e}")))?;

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

    if let Some(choice) = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(msg) = choice.get("message") {
            if let Some(rc) = extract_reasoning_text(msg) {
                events.push(StreamEvent::ReasoningDelta {
                    text: rc.to_string(),
                });
            }
            if let Some(c) = msg.get("content").and_then(Value::as_str) {
                if !c.is_empty() {
                    events.push(StreamEvent::TextDelta {
                        text: c.to_string(),
                    });
                }
            }
            if let Some(refusal) = msg.get("refusal").and_then(Value::as_str) {
                if !refusal.is_empty() {
                    events.push(StreamEvent::RefusalDelta {
                        text: refusal.to_string(),
                    });
                }
            }
            if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                for (i, tc) in tcs.iter().enumerate() {
                    let id = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = tc
                        .get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = tc
                        .get("function")
                        .and_then(|f| f.get("arguments"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !args.trim().is_empty() {
                        serde_json::from_str::<Value>(&args).map_err(|e| {
                            Fault::provider_network(format!(
                                "invalid JSON in upstream tool call arguments for `{name}`: {e}"
                            ))
                        })?;
                    }
                    events.push(StreamEvent::ToolCallStart { index: i, id, name });
                    if !args.is_empty() {
                        events.push(StreamEvent::ToolCallDelta {
                            index: i,
                            arguments_delta: args,
                        });
                    }
                }
            }
        }
        let reason = map_openai_finish(choice.get("finish_reason").and_then(Value::as_str));
        if let Some(u) = parse_openai_usage(v.get("usage")) {
            events.push(StreamEvent::Usage { usage: u });
        }
        events.push(StreamEvent::Finish { reason });
    }

    Ok(AssembledResponse::from_events(&events))
}

pub fn encode_response(resp: &AssembledResponse) -> Value {
    let mut msg = Map::new();
    msg.insert("role".into(), json!("assistant"));
    if resp.text.is_empty() && (!resp.tool_calls.is_empty() || !resp.refusal.is_empty()) {
        msg.insert("content".into(), Value::Null);
    } else {
        msg.insert("content".into(), json!(resp.text));
    }
    if !resp.refusal.is_empty() {
        msg.insert("refusal".into(), json!(resp.refusal));
    }
    if !resp.reasoning.is_empty() {
        msg.insert("reasoning_content".into(), json!(resp.reasoning));
    }
    if !resp.tool_calls.is_empty() {
        let tcs: Vec<Value> = resp
            .tool_calls
            .iter()
            .map(|tc| {
                json!({
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.name,
                        "arguments": tc.arguments,
                    }
                })
            })
            .collect();
        msg.insert("tool_calls".into(), Value::Array(tcs));
    }

    let finish = match resp.finish_reason.unwrap_or(FinishReason::Stop) {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Error => "stop",
    };

    let mut root = Map::new();
    root.insert(
        "id".into(),
        json!(if resp.id.is_empty() {
            format!("chatcmpl-{}", uuid::Uuid::new_v4().simple())
        } else {
            resp.id.clone()
        }),
    );
    root.insert("object".into(), json!("chat.completion"));
    root.insert("created".into(), json!(chrono_now_unix()));
    root.insert("model".into(), json!(resp.model));
    root.insert(
        "choices".into(),
        json!([{
            "index": 0,
            "message": Value::Object(msg),
            "finish_reason": finish,
        }]),
    );
    if let Some(u) = resp.usage {
        root.insert("usage".into(), encode_openai_usage(u));
    }
    Value::Object(root)
}

fn extract_reasoning_text(obj: &Value) -> Option<&str> {
    obj.get("reasoning_content")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            obj.get("reasoning")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
}

fn parse_openai_usage(val: Option<&Value>) -> Option<Usage> {
    let u = val?.as_object()?;
    let input = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output = u
        .get("completion_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cached = u
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning = u
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(Usage {
        input_tokens: input,
        output_tokens: output,
        cached_input_tokens: cached,
        cache_write_input_tokens: 0,
        reasoning_tokens: reasoning,
    })
}

fn encode_openai_usage(u: Usage) -> Value {
    json!({
        "prompt_tokens": u.input_tokens,
        "completion_tokens": u.output_tokens,
        "total_tokens": u.total_tokens(),
        "prompt_tokens_details": {
            "cached_tokens": u.cached_input_tokens,
        },
        "completion_tokens_details": {
            "reasoning_tokens": u.reasoning_tokens,
        }
    })
}

fn map_openai_finish(reason: Option<&str>) -> FinishReason {
    match reason {
        Some("length") => FinishReason::Length,
        Some("tool_calls") | Some("function_call") => FinishReason::ToolCalls,
        Some("content_filter") => FinishReason::ContentFilter,
        _ => FinishReason::Stop,
    }
}

fn chrono_now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Default)]
pub struct OpenAiStreamDecoder {
    sse: SseParser,
    started: bool,
    seen_tools: HashMap<usize, bool>,
    finished: bool,
}

impl StreamDecoder for OpenAiStreamDecoder {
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
            self.handle_frame(frame.data, frame.is_comment, &mut out);
        }
        out
    }

    fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        for frame in self.sse.finish() {
            self.handle_frame(frame.data, frame.is_comment, &mut out);
        }
        out
    }
}

impl OpenAiStreamDecoder {
    fn handle_frame(&mut self, data: String, is_comment: bool, out: &mut Vec<StreamEvent>) {
        if is_comment {
            out.push(StreamEvent::KeepAlive { comment: data });
            return;
        }
        let trimmed = data.trim();
        if trimmed == "[DONE]" {
            if self.started && !self.finished {
                self.finished = true;
                out.push(StreamEvent::Finish {
                    reason: map_openai_finish(Some("stop")),
                });
            }
            return;
        }
        if trimmed.is_empty() {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };

        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            out.push(StreamEvent::Error {
                code: "upstream_stream_error".into(),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("upstream error")
                    .to_string(),
            });
            return;
        }

        if !self.started {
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
            out.push(StreamEvent::Start { id, model });
            self.started = true;
        }

        if let Some(choice) = v
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            if let Some(delta) = choice.get("delta") {
                if let Some(rc) = extract_reasoning_text(delta) {
                    out.push(StreamEvent::ReasoningDelta {
                        text: rc.to_string(),
                    });
                }
                if let Some(c) = delta.get("content").and_then(Value::as_str) {
                    if !c.is_empty() {
                        out.push(StreamEvent::TextDelta {
                            text: c.to_string(),
                        });
                    }
                }
                if let Some(refusal) = delta.get("refusal").and_then(Value::as_str) {
                    if !refusal.is_empty() {
                        out.push(StreamEvent::RefusalDelta {
                            text: refusal.to_string(),
                        });
                    }
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in tcs {
                        let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let id = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let name = tc
                            .get("function")
                            .and_then(|f| f.get("name"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !self.seen_tools.contains_key(&idx)
                            && (!id.is_empty() || !name.is_empty())
                        {
                            self.seen_tools.insert(idx, true);
                            out.push(StreamEvent::ToolCallStart {
                                index: idx,
                                id: if id.is_empty() {
                                    format!("call_{idx}")
                                } else {
                                    id
                                },
                                name,
                            });
                        }
                        if let Some(args) = tc
                            .get("function")
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str)
                        {
                            if !args.is_empty() {
                                out.push(StreamEvent::ToolCallDelta {
                                    index: idx,
                                    arguments_delta: args.to_string(),
                                });
                            }
                        }
                    }
                }
            }
            if let Some(u) = parse_openai_usage(v.get("usage")) {
                out.push(StreamEvent::Usage { usage: u });
            }
            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                self.finished = true;
                out.push(StreamEvent::Finish {
                    reason: map_openai_finish(Some(fr)),
                });
            }
        } else if let Some(u) = parse_openai_usage(v.get("usage")) {
            out.push(StreamEvent::Usage { usage: u });
        }
    }
}

#[derive(Debug, Default)]
pub struct OpenAiStreamEncoder {
    id: String,
    model: String,
    created: i64,
    pending_usage: Option<Usage>,
    sent_done: bool,
}

impl OpenAiStreamEncoder {
    fn ensure_meta(&mut self) {
        if self.id.is_empty() {
            self.id = format!("chatcmpl-{}", uuid::Uuid::new_v4().simple());
        }
        if self.created == 0 {
            self.created = chrono_now_unix();
        }
    }

    fn chunk_line(
        &mut self,
        delta: Value,
        finish_reason: Option<&str>,
        usage: Option<Usage>,
    ) -> String {
        self.ensure_meta();
        let mut root = Map::new();
        root.insert("id".into(), json!(self.id));
        root.insert("object".into(), json!("chat.completion.chunk"));
        root.insert("created".into(), json!(self.created));
        root.insert("model".into(), json!(self.model));
        if let Some(u) = usage {
            root.insert("choices".into(), json!([]));
            root.insert("usage".into(), encode_openai_usage(u));
        } else {
            root.insert(
                "choices".into(),
                json!([{
                    "index": 0,
                    "delta": delta,
                    "finish_reason": finish_reason,
                }]),
            );
        }
        format!("data: {}\n\n", Value::Object(root))
    }
}

impl StreamEncoder for OpenAiStreamEncoder {
    fn encode_event(&mut self, event: &StreamEvent) -> Vec<String> {
        match event {
            StreamEvent::Start { id, model } => {
                if !id.is_empty() {
                    self.id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
                vec![self.chunk_line(json!({ "role": "assistant", "content": "" }), None, None)]
            }
            StreamEvent::TextDelta { text } => {
                vec![self.chunk_line(json!({ "content": text }), None, None)]
            }
            StreamEvent::RefusalDelta { text } => {
                vec![self.chunk_line(json!({ "refusal": text }), None, None)]
            }
            StreamEvent::ReasoningDelta { text } => {
                vec![self.chunk_line(json!({ "reasoning_content": text }), None, None)]
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                vec![self.chunk_line(
                    json!({
                        "tool_calls": [{
                            "index": index,
                            "id": id,
                            "type": "function",
                            "function": { "name": name, "arguments": "" }
                        }]
                    }),
                    None,
                    None,
                )]
            }
            StreamEvent::ToolCallDelta {
                index,
                arguments_delta,
            } => {
                vec![self.chunk_line(
                    json!({
                        "tool_calls": [{
                            "index": index,
                            "function": { "arguments": arguments_delta }
                        }]
                    }),
                    None,
                    None,
                )]
            }
            StreamEvent::Usage { usage } => {
                match self.pending_usage {
                    Some(ref mut prev) => prev.merge_max(usage),
                    None => self.pending_usage = Some(*usage),
                }
                Vec::new()
            }
            StreamEvent::Finish { reason } => {
                let fr = match reason {
                    FinishReason::Stop => "stop",
                    FinishReason::Length => "length",
                    FinishReason::ToolCalls => "tool_calls",
                    FinishReason::ContentFilter => "content_filter",
                    FinishReason::Error => "stop",
                };
                vec![self.chunk_line(json!({}), Some(fr), None)]
            }
            StreamEvent::KeepAlive { comment } => {
                vec![format!(
                    ": {}\n\n",
                    if comment.is_empty() {
                        "keepalive"
                    } else {
                        comment
                    }
                )]
            }
            StreamEvent::Error { code, message } => {
                vec![format!(
                    "data: {}\n\n",
                    json!({ "error": { "code": code, "message": message } })
                )]
            }
        }
    }

    fn finish(&mut self) -> Vec<String> {
        if self.sent_done {
            return Vec::new();
        }
        self.sent_done = true;
        let mut out = Vec::new();
        if let Some(u) = self.pending_usage.take() {
            out.push(self.chunk_line(json!({}), None, Some(u)));
        }
        out.push("data: [DONE]\n\n".to_string());
        out
    }
}
