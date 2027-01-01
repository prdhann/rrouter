use rrouter_core::{
    EmbeddingRequest, Fault, GatewayResult, ImageGenRequest, SpeechRequest, VideoCreateRequest,
};
use serde_json::{Map, Value};

pub fn decode_embedding_request(body: &[u8]) -> GatewayResult<EmbeddingRequest> {
    serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid embedding request JSON: {e}")))
}

pub fn encode_embedding_request(req: &EmbeddingRequest, model: &str) -> Value {
    let mut map = req.extra.clone();
    map.insert("model".into(), Value::String(model.to_string()));
    if let Ok(v) = serde_json::to_value(&req.input) {
        map.insert("input".into(), v);
    }
    if let Some(ref f) = req.encoding_format {
        map.insert("encoding_format".into(), Value::String(f.clone()));
    }
    if let Some(d) = req.dimensions {
        map.insert("dimensions".into(), Value::Number(d.into()));
    }
    if let Some(ref u) = req.user {
        map.insert("user".into(), Value::String(u.clone()));
    }
    Value::Object(map)
}

pub fn decode_image_gen_request(body: &[u8]) -> GatewayResult<ImageGenRequest> {
    serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid image generation request JSON: {e}")))
}

pub fn encode_image_gen_request(req: &ImageGenRequest, model: &str) -> Value {
    let mut map = req.extra.clone();
    map.insert("model".into(), Value::String(model.to_string()));
    map.insert("prompt".into(), Value::String(req.prompt.clone()));
    if let Some(n) = req.n {
        map.insert("n".into(), Value::Number(n.into()));
    }
    if let Some(ref s) = req.size {
        map.insert("size".into(), Value::String(s.clone()));
    }
    if let Some(ref q) = req.quality {
        map.insert("quality".into(), Value::String(q.clone()));
    }
    if let Some(ref rf) = req.response_format {
        map.insert("response_format".into(), Value::String(rf.clone()));
    }
    if let Some(ref st) = req.style {
        map.insert("style".into(), Value::String(st.clone()));
    }
    if let Some(ref u) = req.user {
        map.insert("user".into(), Value::String(u.clone()));
    }
    Value::Object(map)
}

pub fn decode_speech_request(body: &[u8]) -> GatewayResult<SpeechRequest> {
    serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid speech request JSON: {e}")))
}

pub fn encode_speech_request(req: &SpeechRequest, model: &str) -> Value {
    let mut map: Map<String, Value> = req.extra.clone();
    map.insert("model".into(), Value::String(model.to_string()));
    map.insert("input".into(), Value::String(req.input.clone()));
    map.insert("voice".into(), Value::String(req.voice.clone()));
    if let Some(ref rf) = req.response_format {
        map.insert("response_format".into(), Value::String(rf.clone()));
    }
    if let Some(sp) = req.speed {
        if let Some(num) = serde_json::Number::from_f64(sp) {
            map.insert("speed".into(), Value::Number(num));
        }
    }
    Value::Object(map)
}

pub fn decode_video_create_request(body: &[u8]) -> GatewayResult<VideoCreateRequest> {
    serde_json::from_slice(body)
        .map_err(|e| Fault::bad_request(format!("invalid video create request JSON: {e}")))
}

pub fn encode_video_create_request(req: &VideoCreateRequest, model: &str) -> Value {
    let mut map = req.extra.clone();
    map.insert("model".into(), Value::String(model.to_string()));
    map.insert("prompt".into(), Value::String(req.prompt.clone()));
    if let Some(sec) = req.seconds {
        map.insert("seconds".into(), Value::Number(sec.into()));
    }
    if let Some(ref s) = req.size {
        map.insert("size".into(), Value::String(s.clone()));
    }
    Value::Object(map)
}
