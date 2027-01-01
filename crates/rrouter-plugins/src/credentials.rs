use async_trait::async_trait;
use rrouter_core::{
    CredentialSource, Fault, GatewayResult, Plugin, ProviderConfig, ProviderContext,
    ProviderKeyStatus,
};
use rrouter_store::GatewayStore;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::key_runtime::{PickOutcome, ProviderKeyPoolManager};

#[derive(Debug, Clone)]
pub struct ApiKeyCredentialSource {
    store: Arc<GatewayStore>,
    key_pools: Option<Arc<ProviderKeyPoolManager>>,
}

impl ApiKeyCredentialSource {
    pub fn new(store: Arc<GatewayStore>) -> Self {
        Self {
            store,
            key_pools: None,
        }
    }

    pub fn with_key_pools(
        store: Arc<GatewayStore>,
        key_pools: Arc<ProviderKeyPoolManager>,
    ) -> Self {
        Self {
            store,
            key_pools: Some(key_pools),
        }
    }

    fn format_auth_headers(
        &self,
        provider: &ProviderConfig,
        secret_ref: &str,
    ) -> GatewayResult<HashMap<String, String>> {
        let mut headers = HashMap::new();
        if let Some(secret) = self.store.cipher().resolve(secret_ref)? {
            let header_name = provider
                .auth_header
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| provider.preset.default_auth_header());
            let prefix = provider
                .auth_prefix
                .as_deref()
                .unwrap_or_else(|| provider.preset.default_auth_prefix());
            headers.insert(header_name.to_string(), format!("{prefix}{secret}"));
        }
        Ok(headers)
    }
}

#[async_trait]
impl CredentialSource for ApiKeyCredentialSource {
    async fn resolve_headers(
        &self,
        provider: &ProviderConfig,
    ) -> GatewayResult<HashMap<String, String>> {
        if !provider.secret_ref.trim().is_empty() {
            return self.format_auth_headers(provider, &provider.secret_ref);
        }
        let snap = self.store.snapshot();
        if let Some(ref pools) = self.key_pools {
            match pools.pick_key(&snap, provider, &HashSet::new()) {
                PickOutcome::Keyless => return Ok(HashMap::new()),
                PickOutcome::Picked(pk) => {
                    return self.format_auth_headers(provider, &pk.secret_ref);
                }
                PickOutcome::Exhausted => {
                    return Err(Fault::provider_status(
                        http::StatusCode::TOO_MANY_REQUESTS,
                        format!(
                            "all API keys for provider `{}` are unavailable",
                            provider.id
                        ),
                    ));
                }
            }
        }
        if let Some(sref) = snap.provider_keys.get(&provider.id).and_then(|keys| {
            keys.iter()
                .find(|k| k.status == ProviderKeyStatus::Active)
                .map(|k| k.secret_ref.as_str())
        }) {
            return self.format_auth_headers(provider, sref);
        }
        Ok(HashMap::new())
    }

    async fn resolve_headers_with_ref(
        &self,
        provider: &ProviderConfig,
        secret_ref: Option<&str>,
    ) -> GatewayResult<HashMap<String, String>> {
        if let Some(sref) = secret_ref {
            return self.format_auth_headers(provider, sref);
        }
        self.resolve_headers(provider).await
    }
}

pub struct CredentialsPlugin {
    source: Arc<dyn CredentialSource>,
}

impl std::fmt::Debug for CredentialsPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialsPlugin").finish()
    }
}

impl CredentialsPlugin {
    pub fn new(source: Arc<dyn CredentialSource>) -> Self {
        Self { source }
    }
}

#[async_trait]
impl Plugin for CredentialsPlugin {
    fn name(&self) -> &'static str {
        "credentials"
    }

    async fn on_provider(&self, px: &mut ProviderContext) -> GatewayResult<()> {
        let resolved = self
            .source
            .resolve_headers_with_ref(&px.provider, px.selected_secret_ref.as_deref())
            .await?;
        for (k, v) in resolved {
            px.headers.insert(k, v);
        }
        Ok(())
    }
}
