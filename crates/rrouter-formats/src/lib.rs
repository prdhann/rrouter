pub mod anthropic;
pub mod gemini;
pub mod media;
pub mod openai_chat;
pub mod openai_responses;
pub mod sse;

use rrouter_core::{ApiFormat, AssembledResponse, ChatRequest, GatewayResult, StreamEvent};
use serde_json::Value;

pub trait StreamDecoder: Send {
    fn decode_chunk(&mut self, chunk: &[u8]) -> Vec<StreamEvent>;
    fn finish(&mut self) -> Vec<StreamEvent>;
}

pub trait StreamEncoder: Send {
    fn encode_event(&mut self, event: &StreamEvent) -> Vec<String>;
    fn finish(&mut self) -> Vec<String>;
}

pub fn make_stream_decoder(format: ApiFormat) -> Box<dyn StreamDecoder> {
    match format {
        ApiFormat::OpenAiChat => Box::new(openai_chat::OpenAiStreamDecoder::default()),
        ApiFormat::Anthropic => Box::new(anthropic::AnthropicStreamDecoder::default()),
        ApiFormat::OpenAiResponses => Box::new(openai_responses::ResponsesStreamDecoder::default()),
        ApiFormat::Gemini => Box::new(gemini::GeminiStreamDecoder::default()),
    }
}

pub fn make_stream_encoder(format: ApiFormat) -> Box<dyn StreamEncoder> {
    match format {
        ApiFormat::OpenAiChat => Box::new(openai_chat::OpenAiStreamEncoder::default()),
        ApiFormat::Anthropic => Box::new(anthropic::AnthropicStreamEncoder::default()),
        ApiFormat::OpenAiResponses => Box::new(openai_responses::ResponsesStreamEncoder::default()),
        ApiFormat::Gemini => Box::new(gemini::GeminiStreamEncoder::default()),
    }
}

pub fn decode_chat_request(
    format: ApiFormat,
    body: &[u8],
    gemini_model: Option<&str>,
    gemini_stream: bool,
) -> GatewayResult<ChatRequest> {
    match format {
        ApiFormat::OpenAiChat => openai_chat::decode_request(body),
        ApiFormat::Anthropic => anthropic::decode_request(body),
        ApiFormat::OpenAiResponses => openai_responses::decode_request(body),
        ApiFormat::Gemini => {
            gemini::decode_request(gemini_model.unwrap_or(""), body, gemini_stream)
        }
    }
}

pub fn encode_chat_request(format: ApiFormat, req: &ChatRequest) -> GatewayResult<Value> {
    match format {
        ApiFormat::OpenAiChat => openai_chat::encode_request(req),
        ApiFormat::Anthropic => anthropic::encode_request(req),
        ApiFormat::OpenAiResponses => openai_responses::encode_request(req),
        ApiFormat::Gemini => gemini::encode_request(req),
    }
}

/// Returns a deterministic list of request parameters that have no equivalent
/// in `target` format and will be omitted during cross-format translation.
pub fn collect_dropped_params(target: ApiFormat, req: &ChatRequest) -> Vec<String> {
    let mut dropped: Vec<String> = Vec::new();
    let opts = &req.options;

    match target {
        ApiFormat::OpenAiChat => {
            if opts.top_k.is_some() {
                dropped.push("top_k".to_string());
            }
        }
        ApiFormat::Anthropic => {
            if opts.n.is_some_and(|n| n > 1) {
                dropped.push("n".to_string());
            }
            if opts.seed.is_some() {
                dropped.push("seed".to_string());
            }
            if opts.presence_penalty.is_some() {
                dropped.push("presence_penalty".to_string());
            }
            if opts.frequency_penalty.is_some() {
                dropped.push("frequency_penalty".to_string());
            }
        }
        ApiFormat::Gemini => {
            if opts.parallel_tool_calls == Some(false) {
                dropped.push("parallel_tool_calls".to_string());
            }
            if req.user.is_some() {
                dropped.push("user".to_string());
            }
        }
        ApiFormat::OpenAiResponses => {
            if opts.top_k.is_some() {
                dropped.push("top_k".to_string());
            }
            if opts.n.is_some_and(|n| n > 1) {
                dropped.push("n".to_string());
            }
            if opts.seed.is_some() {
                dropped.push("seed".to_string());
            }
            if opts.presence_penalty.is_some() {
                dropped.push("presence_penalty".to_string());
            }
            if opts.frequency_penalty.is_some() {
                dropped.push("frequency_penalty".to_string());
            }
            if !opts.stop.is_empty() {
                dropped.push("stop".to_string());
            }
        }
    }

    if req.source_format != Some(target) {
        for k in req.extra.keys() {
            dropped.push(k.clone());
        }
    }

    dropped.sort();
    dropped.dedup();
    dropped
}

pub fn decode_chat_response(format: ApiFormat, body: &[u8]) -> GatewayResult<AssembledResponse> {
    match format {
        ApiFormat::OpenAiChat => openai_chat::decode_response(body),
        ApiFormat::Anthropic => anthropic::decode_response(body),
        ApiFormat::OpenAiResponses => openai_responses::decode_response(body),
        ApiFormat::Gemini => gemini::decode_response(body),
    }
}

pub fn encode_chat_response(format: ApiFormat, resp: &AssembledResponse) -> Value {
    match format {
        ApiFormat::OpenAiChat => openai_chat::encode_response(resp),
        ApiFormat::Anthropic => anthropic::encode_response(resp),
        ApiFormat::OpenAiResponses => openai_responses::encode_response(resp),
        ApiFormat::Gemini => gemini::encode_response(resp),
    }
}

pub fn try_encode_chat_response(
    format: ApiFormat,
    resp: &AssembledResponse,
) -> GatewayResult<Value> {
    match format {
        ApiFormat::OpenAiChat => Ok(openai_chat::encode_response(resp)),
        ApiFormat::Anthropic => anthropic::try_encode_response(resp),
        ApiFormat::OpenAiResponses => Ok(openai_responses::encode_response(resp)),
        ApiFormat::Gemini => gemini::try_encode_response(resp),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod golden_tests {
    use super::*;
    use rrouter_core::FinishReason;

    #[test]
    fn golden_anthropic_to_openai_request_and_stream_roundtrip() {
        let anthropic_req = br#"{
            "model": "coder",
            "max_tokens": 1024,
            "system": "You are a concise Rust engineer.",
            "thinking": { "type": "enabled", "budget_tokens": 2048 },
            "tools": [{
                "name": "read_file",
                "description": "Reads a file",
                "input_schema": { "type": "object", "properties": { "path": { "type": "string" } } }
            }],
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "Inspect this" },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0=" } }
                ]
            }],
            "stream": true
        }"#;

        let neutral =
            decode_chat_request(ApiFormat::Anthropic, anthropic_req, None, false).unwrap();
        assert_eq!(neutral.model, "coder");
        assert!(neutral.has_images());
        assert_eq!(neutral.tools.len(), 1);

        let openai_json = encode_chat_request(ApiFormat::OpenAiChat, &neutral).unwrap();
        assert_eq!(openai_json["messages"][0]["role"], "system");
        assert_eq!(openai_json["tools"][0]["function"]["name"], "read_file");
        assert_eq!(openai_json["stream_options"]["include_usage"], true);

        let openai_sse = concat!(
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Checking \"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Reading file.\"}}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_abc\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Cargo.toml\\\"}\"}}]}}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: {\"id\":\"chatcmpl-1\",\"model\":\"gpt-4o\",\"choices\":[],\"usage\":{\"prompt_tokens\":42,\"completion_tokens\":18}}\n\n",
            "data: [DONE]\n\n"
        );

        let mut dec = make_stream_decoder(ApiFormat::OpenAiChat);
        let mut events = dec.decode_chunk(openai_sse.as_bytes());
        events.extend(dec.finish());

        let mut enc = make_stream_encoder(ApiFormat::Anthropic);
        let mut wire = String::new();
        for ev in &events {
            for frame in enc.encode_event(ev) {
                wire.push_str(&frame);
            }
        }
        for frame in enc.finish() {
            wire.push_str(&frame);
        }
        assert!(wire.contains("event: message_start"));
        assert!(wire.contains("thinking_delta"));
        assert!(wire.contains("input_json_delta"));
        assert!(wire.contains("event: message_stop"));

        let mut anth_dec = make_stream_decoder(ApiFormat::Anthropic);
        let anth_events = anth_dec.decode_chunk(wire.as_bytes());
        let assembled = AssembledResponse::from_events(&anth_events);
        assert_eq!(assembled.reasoning, "Checking ");
        assert_eq!(assembled.text, "Reading file.");
        assert_eq!(assembled.tool_calls.len(), 1);
        assert_eq!(assembled.tool_calls[0].name, "read_file");
        assert_eq!(
            assembled.tool_calls[0].arguments,
            "{\"path\":\"Cargo.toml\"}"
        );
        assert_eq!(assembled.finish_reason, Some(FinishReason::ToolCalls));
    }

    #[test]
    fn golden_gemini_and_responses_cross_format_translation() {
        let gemini_req = br#"{
            "systemInstruction": { "parts": [{ "text": "Be brief" }] },
            "contents": [{ "role": "user", "parts": [{ "text": "Hi Gemini" }] }],
            "generationConfig": { "temperature": 0.2, "maxOutputTokens": 256 }
        }"#;
        let neutral =
            decode_chat_request(ApiFormat::Gemini, gemini_req, Some("gemini-2.5-pro"), false)
                .unwrap();
        assert_eq!(neutral.model, "gemini-2.5-pro");
        assert_eq!(neutral.system, vec!["Be brief"]);

        let responses_req = encode_chat_request(ApiFormat::OpenAiResponses, &neutral).unwrap();
        assert_eq!(responses_req["instructions"], "Be brief");

        let resp_body = br#"{
            "id": "resp_123",
            "object": "response",
            "status": "completed",
            "model": "gpt-4.1",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{ "type": "output_text", "text": "Hello back!" }]
            }],
            "usage": { "input_tokens": 11, "output_tokens": 5 }
        }"#;
        let assembled = decode_chat_response(ApiFormat::OpenAiResponses, resp_body).unwrap();
        let gemini_out = encode_chat_response(ApiFormat::Gemini, &assembled);
        assert_eq!(
            gemini_out["candidates"][0]["content"]["parts"][0]["text"],
            "Hello back!"
        );
        assert_eq!(gemini_out["usageMetadata"]["promptTokenCount"], 11);
    }

    #[test]
    fn f01_anthropic_mixed_tool_result_and_text_to_openai_chat() {
        let anthropic_req = br#"{
            "model": "m",
            "max_tokens": 64,
            "messages": [
                { "role": "user", "content": "go" },
                { "role": "assistant", "content": [{ "type": "tool_use", "id": "t1", "name": "ls", "input": {} }] },
                {
                    "role": "user",
                    "content": [
                        { "type": "tool_result", "tool_use_id": "t1", "content": "FILE_LIST" },
                        { "type": "text", "text": "lanjut" }
                    ]
                }
            ]
        }"#;

        let neutral =
            decode_chat_request(ApiFormat::Anthropic, anthropic_req, None, false).unwrap();
        let openai = encode_chat_request(ApiFormat::OpenAiChat, &neutral).unwrap();
        let msgs = openai["messages"].as_array().unwrap();
        assert_eq!(
            msgs.len(),
            4,
            "expected user, assistant, tool, user: {msgs:?}"
        );
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "t1");
        assert_eq!(msgs[2]["content"], "FILE_LIST");
        assert_eq!(msgs[3]["role"], "user");
        assert_eq!(msgs[3]["content"], "lanjut");
    }

    #[test]
    fn f12_tool_result_images_preserved_across_4x4_formats() {
        let sources: &[(ApiFormat, &str)] = &[
            (
                ApiFormat::Anthropic,
                r#"{"model":"m","max_tokens":32,"messages":[
                    {"role":"user","content":"go"},
                    {"role":"assistant","content":[{"type":"tool_use","id":"t1","name":"snap","input":{}}]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":[
                        {"type":"text","text":"screenshot"},
                        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AAA="}}
                    ]}]}
                ]}"#,
            ),
            (
                ApiFormat::OpenAiChat,
                r#"{"model":"m","messages":[
                    {"role":"user","content":"go"},
                    {"role":"assistant","content":null,"tool_calls":[{"id":"t1","type":"function","function":{"name":"snap","arguments":"{}"}}]},
                    {"role":"tool","tool_call_id":"t1","content":[
                        {"type":"text","text":"screenshot"},
                        {"type":"image_url","image_url":{"url":"data:image/png;base64,AAA="}}
                    ]}
                ]}"#,
            ),
            (
                ApiFormat::OpenAiResponses,
                r#"{"model":"m","input":[
                    {"type":"message","role":"user","content":[{"type":"input_text","text":"go"}]},
                    {"type":"function_call","call_id":"t1","name":"snap","arguments":"{}"},
                    {"type":"function_call_output","call_id":"t1","output":[
                        {"type":"input_text","text":"screenshot"},
                        {"type":"input_image","image_url":"data:image/png;base64,AAA="}
                    ]}
                ]}"#,
            ),
            (
                ApiFormat::Gemini,
                r#"{"contents":[
                    {"role":"user","parts":[{"text":"go"}]},
                    {"role":"model","parts":[{"functionCall":{"id":"t1","name":"snap","args":{}}}]},
                    {"role":"user","parts":[{"functionResponse":{"id":"t1","name":"snap","response":{"result":"screenshot"},"parts":[{"inlineData":{"mimeType":"image/png","data":"AAA="}}]}}]}
                ]}"#,
            ),
        ];

        let targets = [
            ApiFormat::Anthropic,
            ApiFormat::OpenAiChat,
            ApiFormat::OpenAiResponses,
            ApiFormat::Gemini,
        ];

        for (src_fmt, body) in sources {
            let req = decode_chat_request(*src_fmt, body.as_bytes(), Some("m"), false).unwrap();
            assert!(
                req.has_images(),
                "source {src_fmt} should report has_images=true"
            );

            for dst_fmt in targets {
                let encoded = encode_chat_request(dst_fmt, &req).unwrap();
                let serialized = encoded.to_string();
                assert!(
                    serialized.contains("AAA="),
                    "image data lost translating {src_fmt} -> {dst_fmt}: {serialized}"
                );
                assert!(
                    serialized.contains("screenshot"),
                    "tool result text lost translating {src_fmt} -> {dst_fmt}: {serialized}"
                );
                match dst_fmt {
                    ApiFormat::OpenAiChat => {
                        let msgs = encoded["messages"].as_array().unwrap();
                        assert!(
                            msgs.iter().any(|m| m["role"] == "tool"),
                            "expected tool msg for {src_fmt} -> openai_chat"
                        );
                        assert!(
                            msgs.iter().any(|m| m["role"] == "user"
                                && m["content"]
                                    .as_array()
                                    .map(|a| a.iter().any(|p| p["type"] == "image_url"))
                                    .unwrap_or(false)),
                            "expected follow-up user image_url msg for {src_fmt} -> openai_chat: {encoded}"
                        );
                    }
                    ApiFormat::Gemini => {
                        assert!(
                            serialized.contains("inlineData"),
                            "expected inlineData for {src_fmt} -> gemini: {encoded}"
                        );
                    }
                    ApiFormat::Anthropic => {
                        assert!(
                            serialized.contains("\"type\":\"image\""),
                            "expected image block for {src_fmt} -> anthropic: {encoded}"
                        );
                    }
                    ApiFormat::OpenAiResponses => {
                        assert!(
                            serialized.contains("input_image"),
                            "expected input_image for {src_fmt} -> openai_responses: {encoded}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn f06_anthropic_prompt_cache_token_normalization_non_stream_and_stream() {
        let resp_body = br#"{
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": "claude-sonnet-4",
            "content": [{ "type": "text", "text": "ok" }],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 10,
                "cache_read_input_tokens": 4,
                "cache_creation_input_tokens": 2,
                "output_tokens": 5
            }
        }"#;
        let assembled = decode_chat_response(ApiFormat::Anthropic, resp_body).unwrap();
        let u = assembled.usage.unwrap();
        assert_eq!(u.input_tokens, 16);
        assert_eq!(u.cached_input_tokens, 4);
        assert_eq!(u.cache_write_input_tokens, 2);
        assert_eq!(u.output_tokens, 5);
        assert_eq!(u.total_tokens(), 21);

        let openai_out = encode_chat_response(ApiFormat::OpenAiChat, &assembled);
        assert_eq!(openai_out["usage"]["prompt_tokens"], 16);
        assert_eq!(
            openai_out["usage"]["prompt_tokens_details"]["cached_tokens"],
            4
        );
        assert_eq!(openai_out["usage"]["total_tokens"], 21);

        let anth_out = encode_chat_response(ApiFormat::Anthropic, &assembled);
        assert_eq!(anth_out["usage"]["input_tokens"], 10);
        assert_eq!(anth_out["usage"]["cache_read_input_tokens"], 4);
        assert_eq!(anth_out["usage"]["cache_creation_input_tokens"], 2);

        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"model\":\"c\",\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":4,\"cache_creation_input_tokens\":2,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":9}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
        );
        let mut dec = make_stream_decoder(ApiFormat::Anthropic);
        let mut evs = dec.decode_chunk(sse.as_bytes());
        evs.extend(dec.finish());
        let stream_assembled = AssembledResponse::from_events(&evs);
        let su = stream_assembled.usage.unwrap();
        assert_eq!(su.input_tokens, 16);
        assert_eq!(su.cached_input_tokens, 4);
        assert_eq!(su.cache_write_input_tokens, 2);
        assert_eq!(su.output_tokens, 9);

        let mut enc = make_stream_encoder(ApiFormat::Anthropic);
        let mut wire = String::new();
        for ev in &evs {
            for frame in enc.encode_event(ev) {
                wire.push_str(&frame);
            }
        }
        assert!(
            wire.contains("\"input_tokens\":10"),
            "Anthropic stream re-encode should emit base input_tokens=10: {wire}"
        );
    }

    #[test]
    fn f07_gemini_reasoning_thoughts_included_in_output_tokens() {
        let resp_body = br#"{
            "candidates": [{
                "content": { "role": "model", "parts": [{ "text": "th", "thought": true }, { "text": "ans" }] },
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": 5,
                "candidatesTokenCount": 2,
                "thoughtsTokenCount": 3,
                "cachedContentTokenCount": 1,
                "totalTokenCount": 10
            },
            "modelVersion": "gemini-2.5-pro"
        }"#;
        let assembled = decode_chat_response(ApiFormat::Gemini, resp_body).unwrap();
        let u = assembled.usage.unwrap();
        assert_eq!(u.input_tokens, 5);
        assert_eq!(u.output_tokens, 5);
        assert_eq!(u.reasoning_tokens, 3);
        assert_eq!(u.total_tokens(), 10);

        let openai_out = encode_chat_response(ApiFormat::OpenAiChat, &assembled);
        assert_eq!(openai_out["usage"]["prompt_tokens"], 5);
        assert_eq!(openai_out["usage"]["completion_tokens"], 5);
        assert_eq!(
            openai_out["usage"]["completion_tokens_details"]["reasoning_tokens"],
            3
        );
        assert_eq!(openai_out["usage"]["total_tokens"], 10);

        let gem_out = encode_chat_response(ApiFormat::Gemini, &assembled);
        assert_eq!(gem_out["usageMetadata"]["candidatesTokenCount"], 2);
        assert_eq!(gem_out["usageMetadata"]["thoughtsTokenCount"], 3);
        assert_eq!(gem_out["usageMetadata"]["totalTokenCount"], 10);

        let sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"th\",\"thought\":true},{\"text\":\"ans\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":5,\"candidatesTokenCount\":2,\"thoughtsTokenCount\":3,\"totalTokenCount\":10}}\n\n";
        let mut dec = make_stream_decoder(ApiFormat::Gemini);
        let evs = dec.decode_chunk(sse.as_bytes());
        let stream_assembled = AssembledResponse::from_events(&evs);
        let su = stream_assembled.usage.unwrap();
        assert_eq!(su.output_tokens, 5);
        assert_eq!(su.reasoning_tokens, 3);
        assert_eq!(su.total_tokens(), 10);
    }

    #[test]
    fn f36_gemini_prompt_feedback_block_reason_maps_to_content_filter() {
        let blocked = br#"{"promptFeedback":{"blockReason":"SAFETY"},"usageMetadata":{"promptTokenCount":3,"totalTokenCount":3}}"#;
        let assembled = decode_chat_response(ApiFormat::Gemini, blocked).unwrap();
        assert_eq!(assembled.finish_reason, Some(FinishReason::ContentFilter));
        let openai = encode_chat_response(ApiFormat::OpenAiChat, &assembled);
        assert_eq!(openai["choices"][0]["finish_reason"], "content_filter");
        let anth = encode_chat_response(ApiFormat::Anthropic, &assembled);
        assert_eq!(anth["stop_reason"], "refusal");

        // Stream path
        let sse = "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"},\"usageMetadata\":{\"promptTokenCount\":3,\"totalTokenCount\":3}}\n\n";
        let mut dec = make_stream_decoder(ApiFormat::Gemini);
        let mut evs = dec.decode_chunk(sse.as_bytes());
        evs.extend(dec.finish());
        assert!(
            evs.iter().any(|e| matches!(
                e,
                StreamEvent::Finish {
                    reason: FinishReason::ContentFilter
                }
            )),
            "expected ContentFilter finish event in stream: {evs:?}"
        );
        let mut enc = make_stream_encoder(ApiFormat::OpenAiChat);
        let mut wire = String::new();
        for ev in &evs {
            for f in enc.encode_event(ev) {
                wire.push_str(&f);
            }
        }
        assert!(
            wire.contains("\"finish_reason\":\"content_filter\""),
            "{wire}"
        );
    }

    #[test]
    fn f37_refusal_preserved_and_invalid_tool_args_error() {
        let refusal_resp = br#"{
            "id": "c1",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": null, "refusal": "cannot help with that" },
                "finish_reason": "content_filter"
            }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5 }
        }"#;
        let assembled = decode_chat_response(ApiFormat::OpenAiChat, refusal_resp).unwrap();
        let anth = encode_chat_response(ApiFormat::Anthropic, &assembled);
        assert!(
            anth.to_string().contains("cannot help with that"),
            "Anthropic should preserve refusal text: {anth}"
        );
        let oa = encode_chat_response(ApiFormat::OpenAiChat, &assembled);
        assert_eq!(
            oa["choices"][0]["message"]["refusal"],
            "cannot help with that"
        );
        let gem = encode_chat_response(ApiFormat::Gemini, &assembled);
        assert!(
            gem.to_string().contains("cannot help with that"),
            "Gemini should preserve refusal text: {gem}"
        );
        let resp_api = encode_chat_response(ApiFormat::OpenAiResponses, &assembled);
        assert!(
            resp_api.to_string().contains("cannot help with that"),
            "Responses API should preserve refusal text: {resp_api}"
        );

        let sse = "data: {\"id\":\"1\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"refusal\":\"no way\"},\"finish_reason\":\"content_filter\"}]}\n\ndata: [DONE]\n\n";
        let mut dec = make_stream_decoder(ApiFormat::OpenAiChat);
        let mut evs = dec.decode_chunk(sse.as_bytes());
        evs.extend(dec.finish());
        let mut enc = make_stream_encoder(ApiFormat::Anthropic);
        let mut wire = String::new();
        for ev in &evs {
            for f in enc.encode_event(ev) {
                wire.push_str(&f);
            }
        }
        assert!(wire.contains("no way"), "Stream refusal lost: {wire}");

        let bad_resp = br#"{
            "id": "c2",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{ "id": "a", "type": "function", "function": { "name": "f", "arguments": "not json" } }]
                },
                "finish_reason": "tool_calls"
            }]
        }"#;
        assert!(
            decode_chat_response(ApiFormat::OpenAiChat, bad_resp).is_err(),
            "invalid JSON tool args in response must return error"
        );

        let bad_req = br#"{
            "model": "m",
            "messages": [
                { "role": "user", "content": "go" },
                { "role": "assistant", "content": null, "tool_calls": [{ "id": "a", "type": "function", "function": { "name": "f", "arguments": "not json" } }] }
            ]
        }"#;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, bad_req, None, false).unwrap();
        assert!(
            encode_chat_request(ApiFormat::Anthropic, &neutral).is_err(),
            "invalid JSON tool args to Anthropic must error"
        );
        assert!(
            encode_chat_request(ApiFormat::Gemini, &neutral).is_err(),
            "invalid JSON tool args to Gemini must error"
        );
    }

    #[test]
    fn f34_audio_and_file_parts_mapped_or_rejected_400() {
        let with_file_only = br#"{
            "model": "m",
            "max_tokens": 16,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "summarize" },
                    { "type": "file", "file": { "filename": "a.pdf", "file_data": "data:application/pdf;base64,QQ==" } }
                ]
            }]
        }"#;
        let neutral_file =
            decode_chat_request(ApiFormat::OpenAiChat, with_file_only, None, false).unwrap();

        let anth = encode_chat_request(ApiFormat::Anthropic, &neutral_file).unwrap();
        let anth_blocks = anth["messages"][0]["content"].as_array().unwrap();
        assert!(
            anth_blocks.iter().any(|b| b["type"] == "document"
                && b["source"]["media_type"] == "application/pdf"
                && b["source"]["data"] == "QQ=="),
            "Anthropic should receive document block: {anth}"
        );

        let gem = encode_chat_request(ApiFormat::Gemini, &neutral_file).unwrap();
        let gem_parts = gem["contents"][0]["parts"].as_array().unwrap();
        assert!(
            gem_parts
                .iter()
                .any(|p| p["inlineData"]["mimeType"] == "application/pdf"
                    && p["inlineData"]["data"] == "QQ=="),
            "Gemini should receive PDF inlineData: {gem}"
        );

        let resp_api = encode_chat_request(ApiFormat::OpenAiResponses, &neutral_file).unwrap();
        assert!(
            resp_api.to_string().contains("input_file") && resp_api.to_string().contains("QQ=="),
            "Responses API should receive input_file: {resp_api}"
        );

        let with_audio_and_file = br#"{
            "model": "m",
            "max_tokens": 16,
            "messages": [{
                "role": "user",
                "content": [
                    { "type": "text", "text": "listen" },
                    { "type": "input_audio", "input_audio": { "data": "QQ==", "format": "wav" } },
                    { "type": "file", "file": { "filename": "a.pdf", "file_data": "data:application/pdf;base64,QQ==" } }
                ]
            }]
        }"#;
        let neutral_both =
            decode_chat_request(ApiFormat::OpenAiChat, with_audio_and_file, None, false).unwrap();

        let gem_both = encode_chat_request(ApiFormat::Gemini, &neutral_both).unwrap();
        let gem_both_parts = gem_both["contents"][0]["parts"].as_array().unwrap();
        assert!(
            gem_both_parts
                .iter()
                .any(|p| p["inlineData"]["mimeType"] == "audio/wav"
                    && p["inlineData"]["data"] == "QQ=="),
            "Gemini should receive audio/wav inlineData: {gem_both}"
        );
        assert!(
            gem_both_parts
                .iter()
                .any(|p| p["inlineData"]["mimeType"] == "application/pdf"
                    && p["inlineData"]["data"] == "QQ=="),
            "Gemini should receive application/pdf inlineData: {gem_both}"
        );

        let anth_audio_err = encode_chat_request(ApiFormat::Anthropic, &neutral_both).unwrap_err();
        assert_eq!(anth_audio_err.status.as_u16(), 400);

        let resp_audio_err =
            encode_chat_request(ApiFormat::OpenAiResponses, &neutral_both).unwrap_err();
        assert_eq!(resp_audio_err.status.as_u16(), 400);
    }

    #[test]
    fn f33_request_parameters_mapped_or_reported_dropped() {
        let oa = br#"{
            "model": "m",
            "max_tokens": 9,
            "messages": [{"role": "user", "content": "u"}],
            "stop": ["A", "B"],
            "n": 2,
            "seed": 7,
            "top_p": 0.5,
            "temperature": 0.2,
            "presence_penalty": 0.3,
            "frequency_penalty": 0.4,
            "parallel_tool_calls": false,
            "tool_choice": {"type": "function", "function": {"name": "f"}},
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "s",
                    "schema": {"type": "object", "properties": {"a": {"type": "string"}}}
                }
            },
            "tools": [{"type": "function", "function": {"name": "f", "description": "d", "parameters": {"type": "object", "properties": {}}}}]
        }"#;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, oa, None, false).unwrap();

        // OpenAI -> Anthropic: parallel_tool_calls:false -> disable_parallel_tool_use:true, response_format -> output_config.format
        let anth = encode_chat_request(ApiFormat::Anthropic, &neutral).unwrap();
        assert_eq!(anth["tool_choice"]["type"], "tool");
        assert_eq!(anth["tool_choice"]["name"], "f");
        assert_eq!(anth["tool_choice"]["disable_parallel_tool_use"], true);
        assert_eq!(anth["output_config"]["format"]["type"], "json_schema");

        // OpenAI -> Gemini: seed, presencePenalty, frequencyPenalty, candidateCount
        let gem = encode_chat_request(ApiFormat::Gemini, &neutral).unwrap();
        assert_eq!(gem["generationConfig"]["seed"], 7);
        assert_eq!(gem["generationConfig"]["presencePenalty"], 0.3);
        assert_eq!(gem["generationConfig"]["frequencyPenalty"], 0.4);
        assert_eq!(gem["generationConfig"]["candidateCount"], 2);

        // OpenAI -> Responses: tool_choice, parallel_tool_calls, text.format
        let resp = encode_chat_request(ApiFormat::OpenAiResponses, &neutral).unwrap();
        assert_eq!(resp["tool_choice"]["type"], "function");
        assert_eq!(resp["tool_choice"]["name"], "f");
        assert_eq!(resp["parallel_tool_calls"], false);
        assert_eq!(resp["text"]["format"]["type"], "json_schema");
        assert_eq!(resp["text"]["format"]["name"], "s");

        // Dropped params are surfaced deterministically instead of silently discarded
        assert_eq!(
            collect_dropped_params(ApiFormat::Anthropic, &neutral),
            vec!["frequency_penalty", "n", "presence_penalty", "seed"]
        );
        assert_eq!(
            collect_dropped_params(ApiFormat::Gemini, &neutral),
            vec!["parallel_tool_calls"]
        );
        assert_eq!(
            collect_dropped_params(ApiFormat::OpenAiResponses, &neutral),
            vec!["frequency_penalty", "n", "presence_penalty", "seed", "stop"]
        );

        // Anthropic -> OpenAI Chat maps thinking budget to reasoning_effort and reports top_k dropped
        let anth_in = br#"{
            "model": "m",
            "max_tokens": 9,
            "messages": [{"role": "user", "content": "u"}],
            "top_k": 5,
            "thinking": {"type": "enabled", "budget_tokens": 2000},
            "metadata": {"user_id": "U"}
        }"#;
        let neutral_anth = decode_chat_request(ApiFormat::Anthropic, anth_in, None, false).unwrap();
        let oa_out = encode_chat_request(ApiFormat::OpenAiChat, &neutral_anth).unwrap();
        assert_eq!(oa_out["reasoning_effort"], "low");
        assert_eq!(oa_out["user"], "U");
        assert_eq!(
            collect_dropped_params(ApiFormat::OpenAiChat, &neutral_anth),
            vec!["top_k"]
        );
        assert_eq!(
            collect_dropped_params(ApiFormat::Gemini, &neutral_anth),
            vec!["user"]
        );

        // Unconstrained json_object -> Anthropic returns clear 400
        let json_obj_req = br#"{
            "model": "m",
            "messages": [{"role": "user", "content": "u"}],
            "response_format": {"type": "json_object"}
        }"#;
        let neutral_jo =
            decode_chat_request(ApiFormat::OpenAiChat, json_obj_req, None, false).unwrap();
        let err = encode_chat_request(ApiFormat::Anthropic, &neutral_jo).unwrap_err();
        assert_eq!(err.status.as_u16(), 400);
    }

    #[test]
    fn f09_gemini_function_response_resolves_tool_name_from_prior_tool_use() {
        // Anthropic tool_result omits tool name; Gemini requires the matching function name.
        let anth_in = br#"{
            "model": "m",
            "max_tokens": 5,
            "messages": [
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "t1", "name": "ls", "input": {"a": 1}},
                    {"type": "tool_use", "id": "t2", "name": "read_file", "input": {"p": "x"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t1", "content": "OUT"},
                    {"type": "tool_result", "tool_use_id": "t2", "content": "DATA"}
                ]}
            ]
        }"#;
        let neutral = decode_chat_request(ApiFormat::Anthropic, anth_in, None, false).unwrap();
        let gem = encode_chat_request(ApiFormat::Gemini, &neutral).unwrap();
        let resp_parts = gem["contents"][2]["parts"].as_array().unwrap();
        assert_eq!(resp_parts[0]["functionResponse"]["name"], "ls");
        assert_eq!(resp_parts[0]["functionResponse"]["id"], "t1");
        assert_eq!(resp_parts[1]["functionResponse"]["name"], "read_file");
        assert_eq!(resp_parts[1]["functionResponse"]["id"], "t2");

        // OpenAI Chat role:tool without explicit `name` also resolves from prior assistant tool_calls.
        let oa_in = br#"{
            "model": "m",
            "messages": [
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": null, "tool_calls": [
                    {"id": "call_abc", "type": "function", "function": {"name": "search_docs", "arguments": "{}"}}
                ]},
                {"role": "tool", "tool_call_id": "call_abc", "content": "found"}
            ]
        }"#;
        let neutral_oa = decode_chat_request(ApiFormat::OpenAiChat, oa_in, None, false).unwrap();
        let gem_oa = encode_chat_request(ApiFormat::Gemini, &neutral_oa).unwrap();
        assert_eq!(
            gem_oa["contents"][2]["parts"][0]["functionResponse"]["name"],
            "search_docs"
        );
    }

    #[test]
    fn f10_gemini_duplicate_function_call_names_get_unique_indexed_ids() {
        let gem_in = br#"{
            "contents": [
                {"role": "user", "parts": [{"text": "go"}]},
                {"role": "model", "parts": [
                    {"functionCall": {"name": "f", "args": {"i": 1}}},
                    {"functionCall": {"name": "f", "args": {"i": 2}}}
                ]},
                {"role": "user", "parts": [
                    {"functionResponse": {"name": "f", "response": {"r": 1}}},
                    {"functionResponse": {"name": "f", "response": {"r": 2}}}
                ]}
            ]
        }"#;
        let neutral = decode_chat_request(ApiFormat::Gemini, gem_in, Some("gm"), false).unwrap();
        let oa = encode_chat_request(ApiFormat::OpenAiChat, &neutral).unwrap();
        let msgs = oa["messages"].as_array().unwrap();
        let tcs = msgs[1]["tool_calls"].as_array().unwrap();
        assert_eq!(tcs.len(), 2);
        assert_eq!(tcs[0]["id"], "call_f_0");
        assert_eq!(tcs[1]["id"], "call_f_1");
        assert_ne!(tcs[0]["id"], tcs[1]["id"]);

        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "call_f_0");
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["tool_call_id"], "call_f_1");
    }

    #[test]
    fn f35_gemini_sanitizes_tool_and_response_json_schemas() {
        let oa = br##"{
            "model": "m",
            "max_tokens": 9,
            "messages": [{"role": "user", "content": "u"}],
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "s",
                    "schema": {
                        "$schema": "https://json-schema.org/draft/2020-12/schema",
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "url": {"type": "string", "format": "uri"},
                            "ts": {"type": "string", "format": "date-time"},
                            "opt": {"type": ["string", "null"], "default": "x"}
                        }
                    }
                }
            },
            "tools": [{
                "type": "function",
                "function": {
                    "name": "f",
                    "description": "d",
                    "parameters": {
                        "$schema": "http://json-schema.org/draft-07/schema#",
                        "$defs": {
                            "Item": {
                                "type": "object",
                                "additionalProperties": false,
                                "properties": {
                                    "link": {"type": "string", "format": "uri"}
                                }
                            }
                        },
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "a": {"type": "string", "format": "uri"},
                            "b": {"type": "integer", "format": "int64"},
                            "item": {"$ref": "#/$defs/Item"}
                        }
                    }
                }
            }]
        }"##;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, oa, None, false).unwrap();
        let gem = encode_chat_request(ApiFormat::Gemini, &neutral).unwrap();

        let tool_params = &gem["tools"][0]["functionDeclarations"][0]["parameters"];
        assert!(tool_params.get("$schema").is_none());
        assert!(tool_params.get("$defs").is_none());
        assert!(tool_params.get("additionalProperties").is_none());
        assert!(tool_params["properties"]["a"].get("format").is_none());
        assert_eq!(tool_params["properties"]["b"]["format"], "int64");
        assert!(tool_params["properties"]["item"]
            .get("additionalProperties")
            .is_none());
        assert!(tool_params["properties"]["item"]["properties"]["link"]
            .get("format")
            .is_none());

        let resp_schema = &gem["generationConfig"]["responseSchema"];
        assert!(resp_schema.get("$schema").is_none());
        assert!(resp_schema.get("additionalProperties").is_none());
        assert!(resp_schema["properties"]["url"].get("format").is_none());
        assert_eq!(resp_schema["properties"]["ts"]["format"], "date-time");
        assert_eq!(resp_schema["properties"]["opt"]["type"], "string");
        assert_eq!(resp_schema["properties"]["opt"]["nullable"], true);
        assert!(resp_schema["properties"]["opt"].get("default").is_none());
    }

    #[test]
    fn f38_gemini_image_url_detects_mime_type() {
        let oa = br#"{
            "model": "m",
            "max_tokens": 9,
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": "https://example.com/a.png"}},
                    {"type": "image_url", "image_url": {"url": "https://cdn.example.com/pic.WEBP?w=800#top"}},
                    {"type": "image_url", "image_url": {"url": "https://cdn.example.com/render?fm=gif"}},
                    {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAA"}},
                    {"type": "image_url", "image_url": {"url": "https://example.com/no-extension"}}
                ]
            }]
        }"#;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, oa, None, false).unwrap();
        let gem = encode_chat_request(ApiFormat::Gemini, &neutral).unwrap();
        let parts = gem["contents"][0]["parts"].as_array().unwrap();
        assert_eq!(parts[0]["fileData"]["mimeType"], "image/png");
        assert_eq!(parts[1]["fileData"]["mimeType"], "image/webp");
        assert_eq!(parts[2]["fileData"]["mimeType"], "image/gif");
        assert_eq!(parts[3]["inlineData"]["mimeType"], "image/png");
        assert_eq!(parts[4]["fileData"]["mimeType"], "image/jpeg");
    }

    #[test]
    fn f11_responses_reasoning_item_does_not_become_empty_user_message() {
        // Empty reasoning summary item (P6) must be skipped, not emitted as empty user message.
        let req_empty = br#"{
            "model": "m",
            "input": [
                {"type": "reasoning", "id": "r1", "summary": []},
                {"role": "user", "content": [{"type": "input_text", "text": "hello"}]},
                {"type": "function_call", "call_id": "c1", "name": "f", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "c1", "output": "O"}
            ]
        }"#;
        let neutral =
            decode_chat_request(ApiFormat::OpenAiResponses, req_empty, None, false).unwrap();
        let oa = encode_chat_request(ApiFormat::OpenAiChat, &neutral).unwrap();
        let msgs = oa["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3, "got msgs: {msgs:?}");
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"], "hello");
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["tool_calls"][0]["id"], "c1");
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "c1");

        // Non-empty reasoning summary item preserves reasoning as assistant reasoning, never role:user.
        let req_summary = br#"{
            "model": "m",
            "input": [
                {"role": "user", "content": "hi"},
                {"type": "reasoning", "id": "r2", "summary": [{"type": "summary_text", "text": "thinking step"}]},
                {"type": "function_call", "call_id": "c2", "name": "g", "arguments": "{}"}
            ]
        }"#;
        let neutral2 =
            decode_chat_request(ApiFormat::OpenAiResponses, req_summary, None, false).unwrap();
        let oa2 = encode_chat_request(ApiFormat::OpenAiChat, &neutral2).unwrap();
        let msgs2 = oa2["messages"].as_array().unwrap();
        assert_eq!(msgs2[0]["role"], "user");
        assert_eq!(msgs2[1]["role"], "assistant");
        assert_eq!(msgs2[1]["reasoning_content"], "thinking step");
        assert_eq!(msgs2[1]["tool_calls"][0]["id"], "c2");
    }

    #[test]
    fn f14_openai_chat_recognizes_openrouter_reasoning_field() {
        // Streaming OpenRouter-style `delta.reasoning` with null content
        let mut dec = make_stream_decoder(ApiFormat::OpenAiChat);
        let mut evs = Vec::new();
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":null,"reasoning":"think"}}]}

"#,
        ));
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":"stop"}]}

data: [DONE]

"#,
        ));
        evs.extend(dec.finish());
        let assembled = rrouter_core::AssembledResponse::from_events(&evs);
        assert_eq!(assembled.reasoning, "think");
        assert_eq!(assembled.text, "hi");

        // Non-streaming OpenRouter-style `message.reasoning`
        let body = br#"{
            "id": "c1",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": "ans", "reasoning": "step 1"},
                "finish_reason": "stop"
            }]
        }"#;
        let resp = decode_chat_response(ApiFormat::OpenAiChat, body).unwrap();
        assert_eq!(resp.reasoning, "step 1");
        assert_eq!(resp.text, "ans");

        // Request history with assistant `reasoning` field
        let req_body = br#"{
            "model": "m",
            "messages": [
                {"role": "user", "content": "q"},
                {"role": "assistant", "content": "a", "reasoning": "prior thought"}
            ]
        }"#;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, req_body, None, false).unwrap();
        let anth = encode_chat_request(ApiFormat::Anthropic, &neutral).unwrap();
        assert_eq!(anth["messages"][1]["content"][0]["type"], "thinking");
        assert_eq!(
            anth["messages"][1]["content"][0]["thinking"],
            "prior thought"
        );
    }

    #[test]
    fn f29_openai_and_gemini_stream_usage_chunk_ordering() {
        fn parse_openai_sse_chunks(raw: &str) -> Vec<Value> {
            raw.split("\n\n")
                .filter_map(|frame| {
                    let data = frame.strip_prefix("data: ")?.trim();
                    if data == "[DONE]" {
                        return None;
                    }
                    serde_json::from_str::<Value>(data).ok()
                })
                .collect()
        }

        // OpenAI -> OpenAI (S2): final delta & finish_reason MUST appear before the single usage chunk
        let mut dec = make_stream_decoder(ApiFormat::OpenAiChat);
        let mut enc = make_stream_encoder(ApiFormat::OpenAiChat);
        let mut evs = Vec::new();
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":null,"reasoning":"think"}}]}

"#,
        ));
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","choices":[{"index":0,"delta":{"content":"hi"},"finish_reason":"length"}],"usage":{"prompt_tokens":10,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":6},"completion_tokens_details":{"reasoning_tokens":1}}}

data: [DONE]

"#,
        ));
        evs.extend(dec.finish());
        let mut wire = String::new();
        for ev in &evs {
            for f in enc.encode_event(ev) {
                wire.push_str(&f);
            }
        }
        for f in enc.finish() {
            wire.push_str(&f);
        }
        let chunks = parse_openai_sse_chunks(&wire);
        let usage_indices: Vec<usize> = chunks
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.get("usage").map(|_| i))
            .collect();
        let finish_idx = chunks
            .iter()
            .position(|c| c["choices"][0]["finish_reason"].as_str() == Some("length"))
            .unwrap();
        let content_idx = chunks
            .iter()
            .position(|c| c["choices"][0]["delta"]["content"].as_str() == Some("hi"))
            .unwrap();
        assert_eq!(
            usage_indices.len(),
            1,
            "expected exactly one usage chunk: {chunks:?}"
        );
        assert!(
            content_idx < finish_idx,
            "content must precede finish: {chunks:?}"
        );
        assert!(
            finish_idx < usage_indices[0],
            "usage chunk must follow finish_reason: {chunks:?}"
        );
        assert_eq!(chunks[usage_indices[0]]["usage"]["prompt_tokens"], 10);
        assert_eq!(chunks[usage_indices[0]]["usage"]["completion_tokens"], 2);

        // Gemini -> OpenAI (S6): Gemini sends usageMetadata on every chunk; OpenAI output emits usage ONCE at the end after finish_reason
        let mut gdec = make_stream_decoder(ApiFormat::Gemini);
        let mut oenc = make_stream_encoder(ApiFormat::OpenAiChat);
        let mut gevs = Vec::new();
        gevs.extend(gdec.decode_chunk(
            br#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"th","thought":true},{"text":"ans"}]}}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":2,"thoughtsTokenCount":3,"cachedContentTokenCount":1,"totalTokenCount":10}}

"#,
        ));
        gevs.extend(gdec.decode_chunk(
            br#"data: {"candidates":[{"content":{"role":"model","parts":[{"functionCall":{"name":"f","args":{"q":1}}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":5,"candidatesTokenCount":2,"thoughtsTokenCount":3,"totalTokenCount":10}}

"#,
        ));
        gevs.extend(gdec.finish());
        let mut gwire = String::new();
        for ev in &gevs {
            for f in oenc.encode_event(ev) {
                gwire.push_str(&f);
            }
        }
        for f in oenc.finish() {
            gwire.push_str(&f);
        }
        let gchunks = parse_openai_sse_chunks(&gwire);
        let gusage_indices: Vec<usize> = gchunks
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.get("usage").map(|_| i))
            .collect();
        let gfinish_idx = gchunks
            .iter()
            .position(|c| c["choices"][0]["finish_reason"].is_string())
            .unwrap();
        assert_eq!(
            gusage_indices.len(),
            1,
            "Gemini->OpenAI must emit usage exactly once: {gchunks:?}"
        );
        assert!(
            gfinish_idx < gusage_indices[0],
            "Gemini->OpenAI usage chunk must follow finish_reason: {gchunks:?}"
        );
        assert_eq!(gchunks[gusage_indices[0]]["usage"]["prompt_tokens"], 5);
        assert_eq!(gchunks[gusage_indices[0]]["usage"]["completion_tokens"], 5);
        assert_eq!(
            gchunks[gusage_indices[0]]["usage"]["prompt_tokens_details"]["cached_tokens"],
            1
        );
    }

    fn validate_anthropic_sse_stream(raw: &str) -> Vec<(String, Value)> {
        let mut events = Vec::new();
        let mut started = false;
        let mut stopped = false;
        let mut saw_message_delta = false;
        let mut next_expected_index = 0usize;
        let mut open_block: Option<(usize, String)> = None;
        let mut closed_indices = std::collections::HashSet::new();

        for frame in raw.split("\n\n").filter(|f| !f.trim().is_empty()) {
            let mut ev_name = String::new();
            let mut data = String::new();
            for line in frame.lines() {
                if let Some(rest) = line.strip_prefix("event:") {
                    ev_name = rest.trim().to_string();
                } else if let Some(rest) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(rest.trim());
                }
            }
            let payload: Value = serde_json::from_str(&data).unwrap();
            assert_eq!(
                payload["type"].as_str(),
                Some(ev_name.as_str()),
                "SSE event name `{ev_name}` must match payload type `{payload}`"
            );
            match ev_name.as_str() {
                "ping" | "error" => {}
                "message_start" => {
                    assert!(!started, "duplicate message_start");
                    started = true;
                }
                "content_block_start" => {
                    assert!(started, "content_block_start before message_start");
                    assert!(!stopped, "content_block_start after message_stop");
                    assert!(
                        open_block.is_none(),
                        "cannot start new content block while block {:?} is still open",
                        open_block
                    );
                    let idx = payload["index"].as_u64().unwrap() as usize;
                    assert_eq!(
                        idx, next_expected_index,
                        "content_block_start index {idx} out of order (expected {next_expected_index})"
                    );
                    next_expected_index += 1;
                    let btype = payload["content_block"]["type"]
                        .as_str()
                        .unwrap()
                        .to_string();
                    open_block = Some((idx, btype));
                }
                "content_block_delta" => {
                    let idx = payload["index"].as_u64().unwrap() as usize;
                    assert!(
                        !closed_indices.contains(&idx),
                        "content_block_delta sent to already-stopped block index {idx}: {payload}"
                    );
                    let (open_idx, open_type) = open_block.as_ref().unwrap_or_else(|| {
                        panic!("content_block_delta with no open block: {payload}")
                    });
                    assert_eq!(
                        idx, *open_idx,
                        "content_block_delta index {idx} does not match open block {open_idx}"
                    );
                    let dtype = payload["delta"]["type"].as_str().unwrap();
                    match open_type.as_str() {
                        "text" => assert_eq!(dtype, "text_delta"),
                        "thinking" => {
                            assert!(matches!(dtype, "thinking_delta" | "signature_delta"))
                        }
                        "tool_use" => assert_eq!(dtype, "input_json_delta"),
                        other => panic!("unexpected content block type {other}"),
                    }
                }
                "content_block_stop" => {
                    let idx = payload["index"].as_u64().unwrap() as usize;
                    let (open_idx, _) = open_block.take().unwrap_or_else(|| {
                        panic!("content_block_stop without open block: {payload}")
                    });
                    assert_eq!(idx, open_idx, "content_block_stop index mismatch");
                    assert!(
                        closed_indices.insert(idx),
                        "duplicate content_block_stop for {idx}"
                    );
                }
                "message_delta" => {
                    assert!(started, "message_delta before message_start");
                    assert!(open_block.is_none(), "block still open at message_delta");
                    saw_message_delta = true;
                }
                "message_stop" => {
                    assert!(
                        started && saw_message_delta,
                        "message_stop before message_delta"
                    );
                    assert!(open_block.is_none(), "block still open at message_stop");
                    stopped = true;
                }
                other => panic!("unexpected Anthropic SSE event `{other}`"),
            }
            events.push((ev_name, payload));
        }
        assert!(
            started && saw_message_delta && stopped,
            "incomplete Anthropic SSE stream"
        );
        assert!(
            open_block.is_none(),
            "unclosed content block at end of stream"
        );
        events
    }

    #[test]
    fn f13_anthropic_stream_interleaved_parallel_tool_calls_valid_schema() {
        // S1: OpenAI parallel tool calls with interleaved deltas across indices 0 and 1
        let mut dec = make_stream_decoder(ApiFormat::OpenAiChat);
        let mut enc = make_stream_encoder(ApiFormat::Anthropic);
        let mut evs = Vec::new();
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"f","arguments":"{\"x\":"}},{"index":1,"id":"b","function":{"name":"g","arguments":"{"}}]}}]}

"#,
        ));
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"function":{"arguments":"}"}},{"index":0,"function":{"arguments":"1}"}}]}}]}

"#,
        ));
        evs.extend(dec.decode_chunk(
            br#"data: {"id":"1","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}

data: [DONE]

"#,
        ));
        evs.extend(dec.finish());

        let mut wire = String::new();
        for ev in &evs {
            for f in enc.encode_event(ev) {
                wire.push_str(&f);
            }
        }
        for f in enc.finish() {
            wire.push_str(&f);
        }

        // Must pass strict Anthropic SSE schema validator
        validate_anthropic_sse_stream(&wire);

        // Round-trip through Anthropic stream decoder must reconstruct both tool calls intact
        let mut adec = make_stream_decoder(ApiFormat::Anthropic);
        let mut aevs = adec.decode_chunk(wire.as_bytes());
        aevs.extend(adec.finish());
        let assembled = rrouter_core::AssembledResponse::from_events(&aevs);
        assert_eq!(assembled.tool_calls.len(), 2);
        assert_eq!(assembled.tool_calls[0].id, "a");
        assert_eq!(assembled.tool_calls[0].name, "f");
        assert_eq!(assembled.tool_calls[0].arguments, r#"{"x":1}"#);
        assert_eq!(assembled.tool_calls[1].id, "b");
        assert_eq!(assembled.tool_calls[1].name, "g");
        assert_eq!(assembled.tool_calls[1].arguments, "{}");
        assert_eq!(assembled.finish_reason, Some(FinishReason::ToolCalls));
        assert_eq!(assembled.usage.unwrap().output_tokens, 4);
    }

    #[test]
    fn f30_openai_consecutive_tool_messages_merged_into_single_anthropic_user_message() {
        // P2: parallel tool calls followed by two consecutive OpenAI role:tool messages
        let oa = br#"{
            "model": "m",
            "messages": [
                {"role": "user", "content": "go"},
                {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [
                        {"id": "a", "type": "function", "function": {"name": "f", "arguments": "{}"}},
                        {"id": "b", "type": "function", "function": {"name": "g", "arguments": "{}"}}
                    ]
                },
                {"role": "tool", "tool_call_id": "a", "content": "RA"},
                {"role": "tool", "tool_call_id": "b", "content": "RB"}
            ]
        }"#;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, oa, None, false).unwrap();
        let anth = encode_chat_request(ApiFormat::Anthropic, &neutral).unwrap();
        let msgs = anth["messages"].as_array().unwrap();
        assert_eq!(
            msgs.len(),
            3,
            "consecutive tool results must merge into one Anthropic user message: {msgs:?}"
        );
        assert_eq!(msgs[2]["role"], "user");
        let blocks = msgs[2]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "a");
        assert_eq!(blocks[0]["content"], "RA");
        assert_eq!(blocks[1]["type"], "tool_result");
        assert_eq!(blocks[1]["tool_use_id"], "b");
        assert_eq!(blocks[1]["content"], "RB");
    }

    #[test]
    fn carbon_f10_protocol_conversions_and_stream_eof_finish() {
        // 1. Gemini merges consecutive same-role messages (parallel tool results) & wraps non-object JSON
        let oa_tools = br#"{
            "model": "gemini-2.5-flash",
            "messages": [
                {"role": "user", "content": "run two tools"},
                {
                    "role": "assistant",
                    "content": "Calling both",
                    "tool_calls": [
                        {"id": "c1", "type": "function", "function": {"name": "f1", "arguments": "{}"}},
                        {"id": "c2", "type": "function", "function": {"name": "f2", "arguments": "{}"}}
                    ]
                },
                {"role": "tool", "tool_call_id": "c1", "content": "[1, 2, 3]"},
                {"role": "tool", "tool_call_id": "c2", "content": "123"}
            ]
        }"#;
        let neutral = decode_chat_request(ApiFormat::OpenAiChat, oa_tools, None, false).unwrap();
        let gem = encode_chat_request(ApiFormat::Gemini, &neutral).unwrap();
        let contents = gem["contents"].as_array().unwrap();
        assert_eq!(
            contents.len(),
            3,
            "consecutive Gemini user/tool turns must be merged: {contents:?}"
        );
        assert_eq!(contents[2]["role"], "user");
        let resp_parts = contents[2]["parts"].as_array().unwrap();
        assert_eq!(resp_parts.len(), 2);
        assert!(
            resp_parts[0]["functionResponse"]["response"].is_object(),
            "non-object JSON array tool output must be wrapped in object: {:?}",
            resp_parts[0]
        );
        assert!(
            resp_parts[1]["functionResponse"]["response"].is_object(),
            "non-object JSON primitive tool output must be wrapped in object: {:?}",
            resp_parts[1]
        );

        // 2. OpenAI Responses flushes assistant text message BEFORE function_call
        let resp_req = encode_chat_request(ApiFormat::OpenAiResponses, &neutral).unwrap();
        let input = resp_req["input"].as_array().unwrap();
        let msg_idx = input
            .iter()
            .position(|it| it["type"] == "message" && it["role"] == "assistant")
            .unwrap();
        let call_idx = input
            .iter()
            .position(|it| it["type"] == "function_call")
            .unwrap();
        assert!(
            msg_idx < call_idx,
            "assistant text message (idx {msg_idx}) must precede function_call (idx {call_idx}): {input:?}"
        );

        // 3. Anthropic thinking with Medium/High effort and omitted max_tokens ensures max_tokens > budget_tokens
        let mut req_think = neutral.clone();
        req_think.options.max_output_tokens = None;
        req_think.options.reasoning = Some(rrouter_core::ReasoningConfig {
            effort: Some(rrouter_core::ReasoningEffort::High),
            budget_tokens: None,
            summary: None,
        });
        let anth = encode_chat_request(ApiFormat::Anthropic, &req_think).unwrap();
        let max_tok = anth["max_tokens"].as_u64().unwrap();
        let budget_tok = anth["thinking"]["budget_tokens"].as_u64().unwrap();
        assert!(
            max_tok > budget_tok,
            "Anthropic max_tokens ({max_tok}) must be strictly greater than thinking.budget_tokens ({budget_tok})"
        );

        // 4. GeminiStreamDecoder & ResponsesStreamDecoder flush trailing SSE frame without \n\n on finish()
        let mut gdec = make_stream_decoder(ApiFormat::Gemini);
        let tail_gem = br#"data: {"candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]},"finishReason":"STOP"}]}"#;
        let mut gevs = gdec.decode_chunk(tail_gem);
        gevs.extend(gdec.finish());
        assert!(
            gevs.iter().any(|e| matches!(e, StreamEvent::Finish { .. })),
            "GeminiStreamDecoder::finish must flush trailing frame without \\n\\n: {gevs:?}"
        );

        let mut rdec = make_stream_decoder(ApiFormat::OpenAiResponses);
        let tail_resp = br#"event: response.completed
data: {"type":"response.completed","response":{"id":"r1","status":"completed"}}"#;
        let mut revs = rdec.decode_chunk(tail_resp);
        revs.extend(rdec.finish());
        assert!(
            revs.iter().any(|e| matches!(e, StreamEvent::Finish { .. })),
            "ResponsesStreamDecoder::finish must flush trailing frame without \\n\\n: {revs:?}"
        );
    }
}
