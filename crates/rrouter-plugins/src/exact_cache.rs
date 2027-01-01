use async_trait::async_trait;
use parking_lot::Mutex;
use rrouter_core::{
    AssembledResponse, ChatRequest, ClientContext, Fault, GatewayResult, OutputFilter, Plugin,
    PluginAction, RequestOutcome, StreamEvent,
};
use rrouter_store::GatewayStore;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wildmatch::WildMatch;

#[derive(Debug, Clone)]
struct CachedEntry {
    response: AssembledResponse,
    expires_at: Instant,
}

#[derive(Debug)]
struct CacheInner {
    entries: HashMap<String, CachedEntry>,
    order: VecDeque<String>,
    max_entries: usize,
}

#[derive(Debug, Clone)]
pub struct ExactCachePlugin {
    store: Arc<GatewayStore>,
    default_enabled: bool,
    default_ttl_secs: u64,
    inner: Arc<Mutex<CacheInner>>,
}

impl ExactCachePlugin {
    pub fn new(
        store: Arc<GatewayStore>,
        default_enabled: bool,
        default_ttl_secs: u64,
        max_entries: usize,
    ) -> Self {
        Self {
            store,
            default_enabled,
            default_ttl_secs: default_ttl_secs.max(1),
            inner: Arc::new(Mutex::new(CacheInner {
                entries: HashMap::new(),
                order: VecDeque::new(),
                max_entries: max_entries.max(16),
            })),
        }
    }

    pub fn clear(&self) {
        let mut g = self.inner.lock();
        g.entries.clear();
        g.order.clear();
    }

    pub fn len(&self) -> usize {
        let now = Instant::now();
        let mut g = self.inner.lock();
        g.entries.retain(|_, v| v.expires_at > now);
        g.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn effective_ttl_for_model(&self, model: &str) -> Option<u64> {
        let snap = self.store.snapshot();
        if let Some(rc) = snap.routes.get(model).filter(|r| r.enabled) {
            if let Some(ttl) = rc.exact_cache_ttl_secs {
                return (ttl > 0).then_some(ttl);
            }
        } else {
            for rc in snap
                .routes
                .values()
                .filter(|r| r.enabled && (r.name.contains('*') || r.name.contains('?')))
            {
                if WildMatch::new(&rc.name).matches(model) {
                    if let Some(ttl) = rc.exact_cache_ttl_secs {
                        return (ttl > 0).then_some(ttl);
                    }
                }
            }
        }
        self.default_enabled.then_some(self.default_ttl_secs)
    }

    pub fn compute_scoped_key(client_key_id: Option<&str>, req: &ChatRequest) -> Option<String> {
        let mut normalized = req.clone();

        normalized.stream = false;
        let payload = serde_json::to_vec(&normalized).ok()?;
        let mut hasher = Sha256::new();
        hasher.update(client_key_id.unwrap_or("__local__").as_bytes());
        hasher.update(b"\0");
        hasher.update(&payload);
        Some(hex::encode(hasher.finalize()))
    }

    fn get_cached(&self, key: &str) -> Option<AssembledResponse> {
        let now = Instant::now();
        let mut g = self.inner.lock();
        if let Some(entry) = g.entries.get(key) {
            if entry.expires_at > now {
                return Some(entry.response.clone());
            }
        }
        if g.entries.remove(key).is_some() {
            g.order.retain(|k| k != key);
        }
        None
    }

    fn put_cached(&self, key: String, response: AssembledResponse, ttl_secs: u64) {
        if response.text.is_empty() && response.tool_calls.is_empty() {
            return;
        }
        let now = Instant::now();
        let Some(expires_at) = now.checked_add(Duration::from_secs(ttl_secs.max(1))) else {
            return;
        };
        let mut g = self.inner.lock();
        let CacheInner {
            entries,
            order,
            max_entries,
        } = &mut *g;
        entries.retain(|_, v| v.expires_at > now);
        order.retain(|k| entries.contains_key(k));
        if !entries.contains_key(&key) {
            while entries.len() >= *max_entries {
                if let Some(oldest) = order.pop_front() {
                    entries.remove(&oldest);
                } else {
                    break;
                }
            }
            order.push_back(key.clone());
        }
        entries.insert(
            key,
            CachedEntry {
                response,
                expires_at,
            },
        );
    }
}

struct StreamCacheCaptureFilter {
    cache: ExactCachePlugin,
    cache_key: String,
    ttl_secs: u64,
    events: Vec<StreamEvent>,
    saw_error: bool,
}

impl OutputFilter for StreamCacheCaptureFilter {
    fn filter_event(
        &mut self,
        event: StreamEvent,
        out: &mut Vec<StreamEvent>,
    ) -> GatewayResult<()> {
        if matches!(event, StreamEvent::Error { .. }) {
            self.saw_error = true;
        } else if !matches!(event, StreamEvent::KeepAlive { .. }) {
            self.events.push(event.clone());
        }
        if matches!(event, StreamEvent::Finish { .. }) && !self.saw_error {
            let assembled = AssembledResponse::from_events(&self.events);
            self.cache
                .put_cached(self.cache_key.clone(), assembled, self.ttl_secs);
        }
        out.push(event);
        Ok(())
    }
}

#[async_trait]
impl Plugin for ExactCachePlugin {
    fn name(&self) -> &'static str {
        "exact_cache"
    }

    async fn on_client(&self, cx: &mut ClientContext) -> GatewayResult<PluginAction> {
        if cx.metadata.get("no_cache").is_some_and(|v| v == "1") {
            return Ok(PluginAction::Continue);
        }

        let effective_model = if cx.request.model.trim().is_empty() {
            cx.key_profile
                .as_ref()
                .and_then(|p| p.default_route.as_deref())
                .unwrap_or("")
        } else {
            cx.request.model.trim()
        };

        let Some(ttl_secs) = self.effective_ttl_for_model(effective_model) else {
            return Ok(PluginAction::Continue);
        };

        let owner_id = cx.key_profile.as_ref().map(|p| p.key_id.as_str());
        let Some(cache_key) = Self::compute_scoped_key(owner_id, &cx.request) else {
            return Ok(PluginAction::Continue);
        };

        if let Some(hit) = self.get_cached(&cache_key) {
            cx.metadata
                .insert("exact_cache_hit".to_string(), "1".to_string());
            cx.response_headers
                .insert("x-rrouter-cache".to_string(), "HIT".to_string());
            return Ok(PluginAction::Respond(hit));
        }

        cx.response_headers
            .insert("x-rrouter-cache".to_string(), "MISS".to_string());
        if cx.request.stream {
            cx.add_output_filter(StreamCacheCaptureFilter {
                cache: self.clone(),
                cache_key,
                ttl_secs,
                events: Vec::new(),
                saw_error: false,
            });
        } else {
            cx.metadata.insert("exact_cache_key".to_string(), cache_key);
            cx.metadata
                .insert("exact_cache_ttl".to_string(), ttl_secs.to_string());
        }
        Ok(PluginAction::Continue)
    }

    async fn on_client_end(&self, cx: &ClientContext, result: &Result<(), Fault>) {
        if result.is_err() || !matches!(cx.outcome, RequestOutcome::Ok | RequestOutcome::FallbackOk)
        {
            return;
        }
        if let (Some(key), Some(ttl_raw), Some(resp)) = (
            cx.metadata.get("exact_cache_key"),
            cx.metadata.get("exact_cache_ttl"),
            cx.assembled_response.as_ref(),
        ) {
            if let Ok(ttl) = ttl_raw.parse::<u64>() {
                self.put_cached(key.clone(), resp.clone(), ttl);
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rrouter_core::{ApiFormat, BootConfig, KeyProfile, Message, Role};
    use rrouter_store::SecretCipher;

    #[tokio::test]
    async fn cache_is_isolated_per_client_key() {
        let store = GatewayStore::open(
            &BootConfig {
                db_path: ":memory:".into(),
                ..BootConfig::default()
            },
            SecretCipher::disabled(),
        )
        .unwrap();
        let plugin = ExactCachePlugin::new(store, true, 60, 64);

        let req = ChatRequest {
            model: "gpt-4o".into(),
            messages: vec![Message::text(Role::User, "hello")],
            ..ChatRequest::default()
        };
        let prof_a = KeyProfile {
            key_id: "key-a".into(),
            name: "a".into(),
            ..KeyProfile::default()
        };
        let prof_b = KeyProfile {
            key_id: "key-b".into(),
            name: "b".into(),
            ..KeyProfile::default()
        };

        let mut cx_a1 = ClientContext::new(
            ApiFormat::OpenAiChat,
            "/v1/chat/completions",
            req.clone(),
            Some(prof_a.clone()),
            None,
        );
        assert!(matches!(
            plugin.on_client(&mut cx_a1).await.unwrap(),
            PluginAction::Continue
        ));
        cx_a1.assembled_response = Some(AssembledResponse {
            id: "r1".into(),
            model: "gpt-4o".into(),
            text: "cached-for-a".into(),
            ..AssembledResponse::default()
        });
        plugin.on_client_end(&cx_a1, &Ok(())).await;

        let mut cx_a2 = ClientContext::new(
            ApiFormat::OpenAiChat,
            "/v1/chat/completions",
            req.clone(),
            Some(prof_a),
            None,
        );
        match plugin.on_client(&mut cx_a2).await.unwrap() {
            PluginAction::Respond(r) => assert_eq!(r.text, "cached-for-a"),
            PluginAction::Continue => panic!("expected cache HIT for key-a"),
        }

        let mut cx_b = ClientContext::new(
            ApiFormat::OpenAiChat,
            "/v1/chat/completions",
            req,
            Some(prof_b),
            None,
        );
        assert!(matches!(
            plugin.on_client(&mut cx_b).await.unwrap(),
            PluginAction::Continue
        ));
        assert_eq!(
            cx_b.response_headers
                .get("x-rrouter-cache")
                .map(String::as_str),
            Some("MISS")
        );
    }
}
