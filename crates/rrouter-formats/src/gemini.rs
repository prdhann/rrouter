use rrouter_core::{
    ApiFormat, AssembledResponse, ChatRequest, ContentPart, Fault, FinishReason, GatewayResult,
    GenerationOptions, ImageSource, Message, ReasoningConfig, ReasoningEffort, ResponseFormat,
    Role, StreamEvent, ToolChoice, ToolDefinition, Usage,
};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::openai_chat::{audio_format_to_mime, mime_to_audio_format};
use crate::sse::SseParser;
use crate::{StreamDecoder, StreamEncoder};

pub fn decode_request(model: &str, body: &[u8], stream: bool) -> GatewayResult<ChatRequest> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid Gemini request JSON: {e}")))?;
    let obj = v
        .as_object()
        .ok_or_else(|| Fault::bad_request("request body must be a JSON object"))?;

    let mut system = Vec::new();
    if let Some(si) = obj
        .get("systemInstruction")
        .or_else(|| obj.get("system_instruction"))
    {
        if let Some(parts) = si.get("parts").and_then(Value::as_array) {
            for p in parts {
                if let Some(t) = p.get("text").and_then(Value::as_str) {
                    system.push(t.to_string());
                }
            }
        }
    }

    let mut messages = Vec::new();
    let mut call_idx = 0usize;
    let mut resp_fallback_idx = 0usize;
    let mut pending_call_ids: HashMap<String, VecDeque<String>> = HashMap::new();
    if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
        for c in contents {
            let role = match c.get("role").and_then(Value::as_str).unwrap_or("user") {
                "model" => Role::Assistant,
                "function" => Role::Tool,
                _ => Role::User,
            };
            let mut parts = Vec::new();
            if let Some(arr) = c.get("parts").and_then(Value::as_array) {
                for p in arr {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        if p.get("thought").and_then(Value::as_bool).unwrap_or(false) {
                            parts.push(ContentPart::Reasoning {
                                text: t.to_string(),
                                signature: None,
                            });
                        } else {
                            parts.push(ContentPart::Text {
                                text: t.to_string(),
                            });
                        }
                    } else if let Some(inline) =
                        p.get("inlineData").or_else(|| p.get("inline_data"))
                    {
                        let mime = inline
                            .get("mimeType")
                            .or_else(|| inline.get("mime_type"))
                            .and_then(Value::as_str)
                            .unwrap_or("image/png")
                            .to_string();
                        let data = inline
                            .get("data")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if mime.starts_with("audio/") {
                            parts.push(ContentPart::Audio {
                                format: mime_to_audio_format(&mime),
                                data,
                            });
                        } else if mime.starts_with("image/") {
                            parts.push(ContentPart::Image {
                                source: ImageSource::Base64 {
                                    media_type: mime,
                                    data,
                                },
                                detail: None,
                            });
                        } else {
                            parts.push(ContentPart::File {
                                filename: None,
                                media_type: mime,
                                data: Some(data),
                                url: None,
                                file_id: None,
                            });
                        }
                    } else if let Some(fd) = p.get("fileData").or_else(|| p.get("file_data")) {
                        let url = fd
                            .get("fileUri")
                            .or_else(|| fd.get("file_uri"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let mime = fd
                            .get("mimeType")
                            .or_else(|| fd.get("mime_type"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| infer_image_mime_from_url(&url));
                        if mime.starts_with("image/") {
                            parts.push(ContentPart::Image {
                                source: ImageSource::Url { url },
                                detail: None,
                            });
                        } else {
                            parts.push(ContentPart::File {
                                filename: None,
                                media_type: mime,
                                data: None,
                                url: Some(url),
                                file_id: None,
                            });
                        }
                    } else if let Some(fc) =
                        p.get("functionCall").or_else(|| p.get("function_call"))
                    {
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                let idx = call_idx;
                                call_idx += 1;
                                format!("call_{name}_{idx}")
                            });
                        pending_call_ids
                            .entry(name.clone())
                            .or_default()
                            .push_back(id.clone());
                        let arguments = fc
                            .get("args")
                            .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "{}".into()))
                            .unwrap_or_else(|| "{}".into());
                        parts.push(ContentPart::ToolCall {
                            id,
                            name,
                            arguments,
                        });
                    } else if let Some(fr) = p
                        .get("functionResponse")
                        .or_else(|| p.get("function_response"))
                    {
                        let name = fr.get("name").and_then(Value::as_str).map(str::to_string);
                        let id = fr
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .or_else(|| {
                                name.as_deref().and_then(|n| {
                                    pending_call_ids.get_mut(n).and_then(VecDeque::pop_front)
                                })
                            })
                            .unwrap_or_else(|| {
                                let idx = resp_fallback_idx;
                                resp_fallback_idx += 1;
                                format!("call_{}_{idx}", name.as_deref().unwrap_or("fn"))
                            });
                        let content = fr
                            .get("response")
                            .map(|r| serde_json::to_string(r).unwrap_or_default())
                            .unwrap_or_default();
                        let mut images = Vec::new();
                        if let Some(fr_parts) = fr.get("parts").and_then(Value::as_array) {
                            for fp in fr_parts {
                                if let Some(inline) =
                                    fp.get("inlineData").or_else(|| fp.get("inline_data"))
                                {
                                    images.push(ImageSource::Base64 {
                                        media_type: inline
                                            .get("mimeType")
                                            .or_else(|| inline.get("mime_type"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("image/png")
                                            .to_string(),
                                        data: inline
                                            .get("data")
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                    });
                                } else if let Some(fd) =
                                    fp.get("fileData").or_else(|| fp.get("file_data"))
                                {
                                    images.push(ImageSource::Url {
                                        url: fd
                                            .get("fileUri")
                                            .or_else(|| fd.get("file_uri"))
                                            .and_then(Value::as_str)
                                            .unwrap_or("")
                                            .to_string(),
                                    });
                                }
                            }
                        }
                        parts.push(ContentPart::ToolResult {
                            tool_call_id: id,
                            name,
                            content,
                            is_error: false,
                            images,
                        });
                    }
                }
            }
            let all_tool = !parts.is_empty()
                && parts
                    .iter()
                    .all(|p| matches!(p, ContentPart::ToolResult { .. }));
            messages.push(Message {
                role: if all_tool { Role::Tool } else { role },
                content: parts,
                name: None,
            });
        }
    }

    let mut tools = Vec::new();
    if let Some(arr) = obj.get("tools").and_then(Value::as_array) {
        for group in arr {
            if let Some(decls) = group
                .get("functionDeclarations")
                .or_else(|| group.get("function_declarations"))
                .and_then(Value::as_array)
            {
                for d in decls {
                    if let Some(name) = d.get("name").and_then(Value::as_str) {
                        tools.push(ToolDefinition {
                            name: name.to_string(),
                            description: d
                                .get("description")
                                .and_then(Value::as_str)
                                .map(str::to_string),
                            parameters: d.get("parameters").cloned().unwrap_or_else(|| json!({})),
                            strict: None,
                        });
                    }
                }
            }
        }
    }

    let tool_choice = obj
        .get("toolConfig")
        .and_then(|tc| tc.get("functionCallingConfig"))
        .and_then(|fcc| match fcc.get("mode").and_then(Value::as_str) {
            Some("AUTO") => Some(ToolChoice::Auto),
            Some("NONE") => Some(ToolChoice::None),
            Some("ANY") => fcc
                .get("allowedFunctionNames")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
                .map(|n| ToolChoice::Named {
                    name: n.to_string(),
                })
                .or(Some(ToolChoice::Required)),
            _ => None,
        });

    let gc = obj.get("generationConfig");
    let reasoning = gc
        .and_then(|g| g.get("thinkingConfig"))
        .map(|tc| ReasoningConfig {
            effort: None,
            budget_tokens: tc.get("thinkingBudget").and_then(Value::as_u64),
            summary: tc.get("includeThoughts").and_then(Value::as_bool),
        });

    let response_format = gc.and_then(|g| {
        if g.get("responseMimeType").and_then(Value::as_str) == Some("application/json") {
            if let Some(schema) = g.get("responseSchema") {
                Some(ResponseFormat::JsonSchema {
                    name: "response".into(),
                    description: None,
                    schema: schema.clone(),
                    strict: None,
                })
            } else {
                Some(ResponseFormat::JsonObject)
            }
        } else {
            None
        }
    });

    let options = GenerationOptions {
        max_output_tokens: gc
            .and_then(|g| g.get("maxOutputTokens"))
            .and_then(Value::as_u64),
        temperature: gc
            .and_then(|g| g.get("temperature"))
            .and_then(Value::as_f64),
        top_p: gc.and_then(|g| g.get("topP")).and_then(Value::as_f64),
        top_k: gc.and_then(|g| g.get("topK")).and_then(Value::as_u64),
        n: gc
            .and_then(|g| g.get("candidateCount"))
            .and_then(Value::as_u64)
            .map(|v| v as u32),
        seed: gc.and_then(|g| g.get("seed")).and_then(Value::as_i64),
        presence_penalty: gc
            .and_then(|g| g.get("presencePenalty"))
            .and_then(Value::as_f64),
        frequency_penalty: gc
            .and_then(|g| g.get("frequencyPenalty"))
            .and_then(Value::as_f64),
        stop: gc
            .and_then(|g| g.get("stopSequences"))
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        tool_choice,
        reasoning,
        response_format,
        ..GenerationOptions::default()
    };

    Ok(ChatRequest {
        model: model.to_string(),
        system,
        messages,
        tools,
        options,
        stream,
        previous_response_id: None,
        store: None,
        user: None,
        extra: Map::new(),
        source_format: Some(ApiFormat::Gemini),
    })
}

pub fn encode_request(req: &ChatRequest) -> GatewayResult<Value> {
    let mut obj = Map::new();
    if !req.system.is_empty() {
        obj.insert(
            "systemInstruction".into(),
            json!({ "parts": [{ "text": req.system.join("\n\n") }] }),
        );
    }

    let mut tool_id_to_name: HashMap<&str, &str> = HashMap::new();
    for m in &req.messages {
        for p in &m.content {
            if let ContentPart::ToolCall { id, name, .. } = p {
                if !id.is_empty() && !name.is_empty() {
                    tool_id_to_name.insert(id.as_str(), name.as_str());
                }
            }
        }
    }

    let mut contents: Vec<Value> = Vec::new();
    for m in &req.messages {
        let role = match m.role {
            Role::Assistant => "model",
            _ => "user",
        };
        let mut parts = Vec::new();
        for p in &m.content {
            match p {
                ContentPart::Text { text } => parts.push(json!({ "text": text })),
                ContentPart::Reasoning { text, .. } => {
                    parts.push(json!({ "text": text, "thought": true }));
                }
                ContentPart::Image { source, .. } => match source {
                    ImageSource::Base64 { media_type, data } => {
                        parts.push(json!({
                            "inlineData": { "mimeType": media_type, "data": data }
                        }));
                    }
                    ImageSource::Url { url } => {
                        parts.push(encode_gemini_image_url(url));
                    }
                },
                ContentPart::Audio { format, data } => {
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": audio_format_to_mime(format),
                            "data": data,
                        }
                    }));
                }
                ContentPart::File {
                    media_type,
                    data,
                    url,
                    ..
                } => {
                    if let Some(d) = data {
                        parts.push(json!({
                            "inlineData": { "mimeType": media_type, "data": d }
                        }));
                    } else if let Some(u) = url {
                        parts.push(json!({
                            "fileData": { "mimeType": media_type, "fileUri": u }
                        }));
                    } else {
                        return Err(Fault::bad_request(
                            "Gemini requires inline base64 data or fileUri for file parts (file_id is not supported)",
                        ));
                    }
                }
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    let args: Value = if arguments.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(arguments).map_err(|e| {
                            Fault::bad_request(format!(
                                "invalid JSON in tool call arguments for `{name}`: {e}"
                            ))
                        })?
                    };
                    parts.push(json!({
                        "functionCall": { "id": id, "name": name, "args": args }
                    }));
                }
                ContentPart::ToolResult {
                    tool_call_id,
                    name,
                    content,
                    images,
                    ..
                } => {
                    let resp: Value = match serde_json::from_str::<Value>(content) {
                        Ok(Value::Object(m)) => Value::Object(m),
                        Ok(other) => json!({ "result": other }),
                        Err(_) => json!({ "result": content }),
                    };
                    let resolved_name = name
                        .as_deref()
                        .filter(|n| !n.is_empty())
                        .or_else(|| tool_id_to_name.get(tool_call_id.as_str()).copied())
                        .unwrap_or("tool");
                    parts.push(json!({
                        "functionResponse": {
                            "id": tool_call_id,
                            "name": resolved_name,
                            "response": resp,
                        }
                    }));
                    for img in images {
                        match img {
                            ImageSource::Base64 { media_type, data } => {
                                parts.push(json!({
                                    "inlineData": { "mimeType": media_type, "data": data }
                                }));
                            }
                            ImageSource::Url { url } => {
                                parts.push(encode_gemini_image_url(url));
                            }
                        }
                    }
                }
                ContentPart::Native { .. } => {}
            }
        }
        if !parts.is_empty() {
            let merge_into_prev = contents
                .last()
                .and_then(|c| c.get("role").and_then(Value::as_str))
                == Some(role);
            if merge_into_prev {
                if let Some(prev_parts) = contents
                    .last_mut()
                    .and_then(|c| c.get_mut("parts").and_then(Value::as_array_mut))
                {
                    prev_parts.extend(parts);
                }
            } else {
                contents.push(json!({ "role": role, "parts": parts }));
            }
        }
    }
    obj.insert("contents".into(), Value::Array(contents));

    if !req.tools.is_empty() {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut d = Map::new();
                d.insert("name".into(), json!(t.name));
                if let Some(ref desc) = t.description {
                    d.insert("description".into(), json!(desc));
                }
                d.insert("parameters".into(), sanitize_gemini_schema(&t.parameters));
                Value::Object(d)
            })
            .collect();
        obj.insert("tools".into(), json!([{ "functionDeclarations": decls }]));
    }

    if let Some(ref tc) = req.options.tool_choice {
        let fcc = match tc {
            ToolChoice::Auto => json!({ "mode": "AUTO" }),
            ToolChoice::None => json!({ "mode": "NONE" }),
            ToolChoice::Required => json!({ "mode": "ANY" }),
            ToolChoice::Named { name } => json!({ "mode": "ANY", "allowedFunctionNames": [name] }),
        };
        obj.insert("toolConfig".into(), json!({ "functionCallingConfig": fcc }));
    }

    let mut gc = Map::new();
    if let Some(v) = req.options.max_output_tokens {
        gc.insert("maxOutputTokens".into(), json!(v));
    }
    if let Some(v) = req.options.temperature {
        gc.insert("temperature".into(), json!(v));
    }
    if let Some(v) = req.options.top_p {
        gc.insert("topP".into(), json!(v));
    }
    if let Some(v) = req.options.top_k {
        gc.insert("topK".into(), json!(v));
    }
    if let Some(v) = req.options.n {
        gc.insert("candidateCount".into(), json!(v));
    }
    if let Some(v) = req.options.seed {
        gc.insert("seed".into(), json!(v));
    }
    if let Some(v) = req.options.presence_penalty {
        gc.insert("presencePenalty".into(), json!(v));
    }
    if let Some(v) = req.options.frequency_penalty {
        gc.insert("frequencyPenalty".into(), json!(v));
    }
    if !req.options.stop.is_empty() {
        gc.insert("stopSequences".into(), json!(req.options.stop));
    }
    if let Some(ref r) = req.options.reasoning {
        let budget = r.budget_tokens.unwrap_or(match r.effort {
            Some(ReasoningEffort::Off) => 0,
            Some(ReasoningEffort::Low) => 2048,
            Some(ReasoningEffort::High) => 16384,
            _ => 8192,
        });
        gc.insert(
            "thinkingConfig".into(),
            json!({
                "thinkingBudget": budget,
                "includeThoughts": r.summary.unwrap_or(true),
            }),
        );
    }
    if let Some(ref rf) = req.options.response_format {
        match rf {
            ResponseFormat::JsonObject => {
                gc.insert("responseMimeType".into(), json!("application/json"));
            }
            ResponseFormat::JsonSchema { schema, .. } => {
                gc.insert("responseMimeType".into(), json!("application/json"));
                gc.insert("responseSchema".into(), sanitize_gemini_schema(schema));
            }
            ResponseFormat::Text => {}
        }
    }
    if !gc.is_empty() {
        obj.insert("generationConfig".into(), Value::Object(gc));
    }

    Ok(Value::Object(obj))
}

fn encode_gemini_image_url(url: &str) -> Value {
    if let Some(rest) = url.strip_prefix("data:") {
        if let Some((meta, data)) = rest.split_once(',') {
            let mime = meta
                .split(';')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("image/png");
            return json!({
                "inlineData": { "mimeType": mime, "data": data }
            });
        }
    }
    json!({
        "fileData": {
            "mimeType": infer_image_mime_from_url(url),
            "fileUri": url,
        }
    })
}

fn infer_image_mime_from_url(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("data:") {
        if let Some((meta, _)) = rest.split_once(',') {
            if let Some(mime) = meta.split(';').next().map(str::trim) {
                if !mime.is_empty() {
                    return mime.to_string();
                }
            }
        }
    }
    let no_frag = url.split('#').next().unwrap_or(url);
    let (path_part, query_part) = match no_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (no_frag, None),
    };
    if let Some(segment) = path_part.rsplit('/').next() {
        if let Some((_, ext)) = segment.rsplit_once('.') {
            if let Some(mime) = image_ext_to_mime(ext) {
                return mime.to_string();
            }
        }
    }
    if let Some(q) = query_part {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let key = k.to_ascii_lowercase();
                let val = v.to_ascii_lowercase();
                if matches!(key.as_str(), "mime" | "content_type" | "content-type")
                    && val.starts_with("image/")
                {
                    return val;
                }
                if matches!(key.as_str(), "fm" | "format" | "ext") {
                    if let Some(mime) = image_ext_to_mime(&val) {
                        return mime.to_string();
                    }
                }
            }
        }
    }
    "image/jpeg".to_string()
}

fn image_ext_to_mime(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" | "jpe" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "heic" => Some("image/heic"),
        "heif" => Some("image/heif"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        "tif" | "tiff" => Some("image/tiff"),
        "avif" => Some("image/avif"),
        _ => None,
    }
}

fn sanitize_gemini_schema(schema: &Value) -> Value {
    let mut defs: HashMap<String, Value> = HashMap::new();
    if let Some(obj) = schema.as_object() {
        for key in ["$defs", "definitions"] {
            if let Some(map) = obj.get(key).and_then(Value::as_object) {
                for (k, v) in map {
                    defs.insert(k.clone(), v.clone());
                }
            }
        }
    }
    let mut visiting = HashSet::new();
    sanitize_gemini_schema_node(schema, &defs, &mut visiting)
}

fn sanitize_gemini_schema_node(
    node: &Value,
    defs: &HashMap<String, Value>,
    visiting: &mut HashSet<String>,
) -> Value {
    let Some(obj) = node.as_object() else {
        return node.clone();
    };

    if let Some(ref_str) = obj.get("$ref").and_then(Value::as_str) {
        let ref_name = ref_str
            .strip_prefix("#/$defs/")
            .or_else(|| ref_str.strip_prefix("#/definitions/"));
        if let Some(name) = ref_name {
            if let Some(target) = defs.get(name) {
                if visiting.insert(name.to_string()) {
                    let mut resolved = sanitize_gemini_schema_node(target, defs, visiting);
                    visiting.remove(name);
                    if let Some(res_obj) = resolved.as_object_mut() {
                        if let Some(desc) = obj.get("description") {
                            res_obj
                                .entry("description".to_string())
                                .or_insert_with(|| desc.clone());
                        }
                    }
                    return resolved;
                }
            }
        }
    }

    const UNSUPPORTED_KEYS: &[&str] = &[
        "$schema",
        "$id",
        "$comment",
        "$vocabulary",
        "$defs",
        "definitions",
        "$ref",
        "additionalProperties",
        "unevaluatedProperties",
        "patternProperties",
        "default",
        "examples",
        "deprecated",
        "readOnly",
        "writeOnly",
        "contentEncoding",
        "contentMediaType",
        "strict",
        "propertyNames",
        "dependentRequired",
        "dependentSchemas",
        "if",
        "then",
        "else",
        "not",
    ];

    let mut out = Map::new();
    let mut effective_type: Option<String> = None;

    for (k, v) in obj {
        if UNSUPPORTED_KEYS.contains(&k.as_str()) {
            continue;
        }
        match k.as_str() {
            "type" => match v {
                Value::String(s) => {
                    effective_type = Some(s.clone());
                    out.insert(k.clone(), v.clone());
                }
                Value::Array(arr) => {
                    let mut has_null = false;
                    let mut non_null: Vec<String> = Vec::new();
                    for item in arr {
                        if let Some(t) = item.as_str() {
                            if t == "null" {
                                has_null = true;
                            } else {
                                non_null.push(t.to_string());
                            }
                        }
                    }
                    if has_null {
                        out.insert("nullable".into(), json!(true));
                    }
                    if non_null.len() == 1 {
                        effective_type = Some(non_null[0].clone());
                        out.insert("type".into(), json!(non_null[0]));
                    } else if non_null.len() > 1 {
                        let any_of: Vec<Value> =
                            non_null.into_iter().map(|t| json!({ "type": t })).collect();
                        out.insert("anyOf".into(), Value::Array(any_of));
                    }
                }
                _ => {}
            },
            "const" => {
                if !obj.contains_key("enum") {
                    out.insert("enum".into(), Value::Array(vec![v.clone()]));
                }
            }
            "format" => {
                // Validated after `type` is resolved below.
            }
            "properties" => {
                if let Some(props) = v.as_object() {
                    let mut sanitized_props = Map::new();
                    for (pk, pv) in props {
                        sanitized_props
                            .insert(pk.clone(), sanitize_gemini_schema_node(pv, defs, visiting));
                    }
                    out.insert(k.clone(), Value::Object(sanitized_props));
                }
            }
            "items" => {
                if v.is_object() {
                    out.insert(k.clone(), sanitize_gemini_schema_node(v, defs, visiting));
                }
            }
            "anyOf" | "oneOf" | "allOf" => {
                if let Some(arr) = v.as_array() {
                    let sanitized_arr: Vec<Value> = arr
                        .iter()
                        .map(|item| sanitize_gemini_schema_node(item, defs, visiting))
                        .collect();
                    out.insert(k.clone(), Value::Array(sanitized_arr));
                }
            }
            _ => {
                out.insert(k.clone(), v.clone());
            }
        }
    }

    if let Some(fmt) = obj.get("format").and_then(Value::as_str) {
        let supported = match effective_type.as_deref() {
            Some("integer") => matches!(fmt, "int32" | "int64"),
            Some("number") => matches!(fmt, "float" | "double"),
            Some("string") | None => matches!(fmt, "enum" | "date-time"),
            _ => false,
        };
        if supported {
            out.insert("format".into(), json!(fmt));
        }
    }

    Value::Object(out)
}

pub fn decode_response(body: &[u8]) -> GatewayResult<AssembledResponse> {
    let v: Value = serde_json::from_slice(body)
        .map_err(|e| Fault::provider_network(format!("invalid Gemini response JSON: {e}")))?;
    let mut events = vec![StreamEvent::Start {
        id: format!("gem_{}", uuid::Uuid::new_v4().simple()),
        model: v
            .get("modelVersion")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }];
    let mut tool_idx = 0usize;
    decode_gemini_payload(&v, &mut tool_idx, &mut events);
    Ok(AssembledResponse::from_events(&events))
}

fn decode_gemini_payload(v: &Value, tool_idx: &mut usize, events: &mut Vec<StreamEvent>) {
    let mut finish_reason: Option<FinishReason> = None;
    if let Some(cand) = v
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(parts) = cand
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for p in parts {
                if let Some(t) = p.get("text").and_then(Value::as_str) {
                    if p.get("thought").and_then(Value::as_bool).unwrap_or(false) {
                        events.push(StreamEvent::ReasoningDelta {
                            text: t.to_string(),
                        });
                    } else if !t.is_empty() {
                        events.push(StreamEvent::TextDelta {
                            text: t.to_string(),
                        });
                    }
                } else if let Some(fc) = p.get("functionCall") {
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let id = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}_{}", name, *tool_idx));
                    let args = fc
                        .get("args")
                        .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "{}".into()))
                        .unwrap_or_else(|| "{}".into());
                    let idx = *tool_idx;
                    *tool_idx += 1;
                    events.push(StreamEvent::ToolCallStart {
                        index: idx,
                        id,
                        name,
                    });
                    events.push(StreamEvent::ToolCallDelta {
                        index: idx,
                        arguments_delta: args,
                    });
                }
            }
        }
        if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
            let reason = if *tool_idx > 0 {
                FinishReason::ToolCalls
            } else {
                match fr {
                    "MAX_TOKENS" => FinishReason::Length,
                    "SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII"
                    | "IMAGE_SAFETY" => FinishReason::ContentFilter,
                    _ => FinishReason::Stop,
                }
            };
            finish_reason = Some(reason);
        }
    }
    if finish_reason.is_none() {
        if let Some(reason) = v
            .get("promptFeedback")
            .or_else(|| v.get("prompt_feedback"))
            .and_then(|pf| pf.get("blockReason").or_else(|| pf.get("block_reason")))
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty() && *r != "BLOCK_REASON_UNSPECIFIED")
        {
            let _ = reason;
            finish_reason = Some(FinishReason::ContentFilter);
        }
    }
    if let Some(um) = v.get("usageMetadata") {
        let candidates = um
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let thoughts = um
            .get("thoughtsTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        events.push(StreamEvent::Usage {
            usage: Usage {
                input_tokens: um
                    .get("promptTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                output_tokens: candidates.saturating_add(thoughts),
                cached_input_tokens: um
                    .get("cachedContentTokenCount")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                cache_write_input_tokens: 0,
                reasoning_tokens: thoughts,
            },
        });
    }
    if let Some(reason) = finish_reason {
        events.push(StreamEvent::Finish { reason });
    }
}

pub fn encode_response(resp: &AssembledResponse) -> Value {
    try_encode_response(resp).unwrap_or_else(|e| {
        json!({
            "error": {
                "code": e.status.as_u16(),
                "message": e.message,
                "status": e.code.to_uppercase(),
            }
        })
    })
}

pub fn try_encode_response(resp: &AssembledResponse) -> GatewayResult<Value> {
    let mut parts = Vec::new();
    if !resp.reasoning.is_empty() {
        parts.push(json!({ "text": resp.reasoning, "thought": true }));
    }
    if !resp.text.is_empty() {
        parts.push(json!({ "text": resp.text }));
    }
    if !resp.refusal.is_empty() {
        parts.push(json!({ "text": resp.refusal }));
    }
    for tc in &resp.tool_calls {
        let args: Value = if tc.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&tc.arguments).map_err(|e| {
                Fault::provider_network(format!(
                    "invalid JSON in tool call arguments for `{}`: {e}",
                    tc.name
                ))
            })?
        };
        parts.push(json!({
            "functionCall": { "id": tc.id, "name": tc.name, "args": args }
        }));
    }
    let finish = match resp.finish_reason.unwrap_or(FinishReason::Stop) {
        FinishReason::Length => "MAX_TOKENS",
        FinishReason::ContentFilter => "SAFETY",
        _ => "STOP",
    };
    let u = resp.usage.unwrap_or_default();
    Ok(json!({
        "candidates": [{
            "index": 0,
            "content": { "role": "model", "parts": parts },
            "finishReason": finish,
        }],
        "usageMetadata": {
            "promptTokenCount": u.input_tokens,
            "candidatesTokenCount": u.output_tokens.saturating_sub(u.reasoning_tokens),
            "totalTokenCount": u.total_tokens(),
            "cachedContentTokenCount": u.cached_input_tokens,
            "thoughtsTokenCount": u.reasoning_tokens,
        },
        "modelVersion": resp.model,
    }))
}

#[derive(Debug, Default)]
pub struct GeminiStreamDecoder {
    sse: SseParser,
    started: bool,
    tool_idx: usize,
}

impl StreamDecoder for GeminiStreamDecoder {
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

impl GeminiStreamDecoder {
    fn handle_frame(&mut self, data: String, is_comment: bool, out: &mut Vec<StreamEvent>) {
        if is_comment {
            out.push(StreamEvent::KeepAlive { comment: data });
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data.trim()) else {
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
            self.started = true;
            out.push(StreamEvent::Start {
                id: format!("gem_{}", uuid::Uuid::new_v4().simple()),
                model: v
                    .get("modelVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
        decode_gemini_payload(&v, &mut self.tool_idx, out);
    }
}

#[derive(Debug, Default)]
pub struct GeminiStreamEncoder {
    model: String,
    pending_tools: Vec<(usize, String, String, String)>,
    last_usage: Usage,
}

impl StreamEncoder for GeminiStreamEncoder {
    fn encode_event(&mut self, event: &StreamEvent) -> Vec<String> {
        match event {
            StreamEvent::Start { model, .. } => {
                if !model.is_empty() {
                    self.model = model.clone();
                }
                Vec::new()
            }
            StreamEvent::TextDelta { text } | StreamEvent::RefusalDelta { text } => {
                let payload = json!({
                    "candidates": [{
                        "index": 0,
                        "content": { "role": "model", "parts": [{ "text": text }] }
                    }],
                    "modelVersion": self.model,
                });
                vec![format!("data: {payload}\n\n")]
            }
            StreamEvent::ReasoningDelta { text } => {
                let payload = json!({
                    "candidates": [{
                        "index": 0,
                        "content": { "role": "model", "parts": [{ "text": text, "thought": true }] }
                    }],
                    "modelVersion": self.model,
                });
                vec![format!("data: {payload}\n\n")]
            }
            StreamEvent::ToolCallStart { index, id, name } => {
                self.pending_tools
                    .push((*index, id.clone(), name.clone(), String::new()));

                vec![": tool_call_buffering\n\n".to_string()]
            }
            StreamEvent::ToolCallDelta {
                index,
                arguments_delta,
            } => {
                if let Some(t) = self.pending_tools.iter_mut().find(|x| x.0 == *index) {
                    t.3.push_str(arguments_delta);
                }
                Vec::new()
            }
            StreamEvent::Usage { usage } => {
                self.last_usage.merge_max(usage);
                Vec::new()
            }
            StreamEvent::Finish { reason } => {
                let mut parts = Vec::new();
                for (_, id, name, args_str) in self.pending_tools.drain(..) {
                    let args: Value = if args_str.trim().is_empty() {
                        json!({})
                    } else {
                        match serde_json::from_str(&args_str) {
                            Ok(v) => v,
                            Err(e) => {
                                return vec![format!(
                                    "data: {}\n\n",
                                    json!({
                                        "error": {
                                            "status": "invalid_tool_arguments",
                                            "message": format!("invalid JSON in tool call arguments for `{name}`: {e}"),
                                        }
                                    })
                                )];
                            }
                        }
                    };
                    parts.push(json!({
                        "functionCall": { "id": id, "name": name, "args": args }
                    }));
                }
                let fr = match reason {
                    FinishReason::Length => "MAX_TOKENS",
                    FinishReason::ContentFilter => "SAFETY",
                    _ => "STOP",
                };
                let payload = json!({
                    "candidates": [{
                        "index": 0,
                        "content": { "role": "model", "parts": parts },
                        "finishReason": fr,
                    }],
                    "usageMetadata": {
                        "promptTokenCount": self.last_usage.input_tokens,
                        "candidatesTokenCount": self
                            .last_usage
                            .output_tokens
                            .saturating_sub(self.last_usage.reasoning_tokens),
                        "totalTokenCount": self.last_usage.total_tokens(),
                        "cachedContentTokenCount": self.last_usage.cached_input_tokens,
                        "thoughtsTokenCount": self.last_usage.reasoning_tokens,
                    },
                    "modelVersion": self.model,
                });
                vec![format!("data: {payload}\n\n")]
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
                    json!({ "error": { "status": code, "message": message } })
                )]
            }
        }
    }

    fn finish(&mut self) -> Vec<String> {
        Vec::new()
    }
}
