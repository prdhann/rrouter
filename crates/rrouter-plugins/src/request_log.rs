use async_trait::async_trait;
use rrouter_core::{ClientContext, Fault, Plugin};
use rrouter_store::GatewayStore;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct RequestLogPlugin {
    store: Arc<GatewayStore>,
}

impl RequestLogPlugin {
    pub fn new(store: Arc<GatewayStore>) -> Self {
        Self { store }
    }
}

#[async_trait]
impl Plugin for RequestLogPlugin {
    fn name(&self) -> &'static str {
        "request_log"
    }

    async fn on_client_end(&self, cx: &ClientContext, _result: &Result<(), Fault>) {
        self.store.record_log(cx.to_log_entry());
    }
}
