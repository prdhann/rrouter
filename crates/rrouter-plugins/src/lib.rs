pub mod budget;
pub mod compression;
pub mod credentials;
pub mod exact_cache;
pub mod key_runtime;
#[cfg(feature = "pricing")]
pub mod pricing;
#[cfg(feature = "request-log")]
pub mod request_log;
#[cfg(feature = "responses-state")]
pub mod responses_state;
#[cfg(feature = "routing")]
pub mod routing;
#[cfg(feature = "vision-adapter")]
pub mod vision_adapter;

pub use budget::{
    BudgetPlugin, BudgetReservationGuard, BudgetTracker, ClientBudgetStatus,
    DEFAULT_ESTIMATED_OUTPUT_TOKENS,
};
pub use compression::{compress_tool_text, ToolCompressionPlugin};
pub use credentials::{ApiKeyCredentialSource, CredentialsPlugin};
pub use exact_cache::ExactCachePlugin;
pub use key_runtime::{
    classify_auth_failure, test_provider_key_connection, AuthFailureClass, KeyRuntimeStatus,
    PickOutcome, PickedProviderKey, ProviderKeyPoolManager, ProviderKeyTestResult,
};
#[cfg(feature = "pricing")]
pub use pricing::{
    estimate_cost_usd, estimate_hedge_lost_cost_usd, estimate_image_cost_usd,
    estimate_request_input_tokens, estimate_speech_cost_usd, estimate_text_tokens,
    estimate_transcription_cost_usd, estimate_transcription_cost_usd_with_bytes,
    estimate_video_cost_usd, PricingPlugin,
};
#[cfg(feature = "request-log")]
pub use request_log::RequestLogPlugin;
#[cfg(feature = "responses-state")]
pub use responses_state::ResponsesStatePlugin;
#[cfg(feature = "routing")]
pub use routing::{
    ExecutionPermits, KeyRateLimiter, ProviderHealthStatus, ResolvedRoute, RouteSimulationResult,
    RoutingEngine, SimulatedCandidate,
};
#[cfg(feature = "vision-adapter")]
pub use vision_adapter::{route_vision_warnings, VisionAdapterPlugin, VisionPrivacyWarning};
