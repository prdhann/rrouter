# Changelog — rrouter (Riel Router)

## v0.7.0 (Unreleased)

- **F-01**: Preserve `tool_result` blocks as separate `role: "tool"` messages before trailing user content when translating mixed messages (e.g., Anthropic → OpenAI Chat).
- **F-12**: Preserve images inside `tool_result` across all 4 formats (Anthropic image blocks, OpenAI Chat/Responses follow-up user image messages, Gemini `inlineData`/`fileData`).
- **F-06**: Normalize Anthropic prompt cache usage (`input_tokens = base + cache_read + cache_creation`) in decoder and persist `cache_write_input_tokens` in `usage_log` (schema v5).
- **F-07**: Include Gemini `thoughtsTokenCount` in normalized `output_tokens` so output and total token accounting match `totalTokenCount`.
- **F-36**: Map Gemini `promptFeedback.blockReason` (and safety finish reasons) to `FinishReason::ContentFilter` in both non-stream and stream responses.
- **F-37**: Preserve assistant `refusal` content across formats (non-stream and stream) and return explicit errors on invalid JSON tool call arguments instead of silently substituting `{}`.
- **F-34**: Map `input_audio` and `file` (PDF/document) content parts across formats (Anthropic `document`, Gemini `inlineData`/`fileData`, OpenAI Responses `input_file`) and return HTTP 400 when a target format does not support them.
- **F-33**: Map cross-format request parameters (`parallel_tool_calls:false` → Anthropic `disable_parallel_tool_use`, `tool_choice`/`response_format` → Responses & Anthropic `output_config`, `seed`/`presence_penalty`/`frequency_penalty`/`n` → Gemini) and surface untranslatable parameters via `x-rrouter-dropped-params` header (or HTTP 400 for Anthropic `json_object`).
- **F-02**: Finalize streaming logs on client disconnect with outcome `client_disconnect`, estimated input/output tokens, and estimated USD cost billed to client budgets.
- **F-16**: Bill and log vision adapter upstream calls to the requesting client key's budget and `usage_log`, and estimate STT transcription duration from upload size (minimum 1s) when upstream omits `duration`.
- **F-15**: Reserve estimated tokens and USD cost in-memory at request admission (`max_output_tokens`, or 32-token default output when omitted) and reconcile atomically on completion/error so parallel requests cannot overshoot daily/monthly budgets or TPM limits.
- **F-03**: Enforce global concurrency and per-key RPM/concurrency limits in a single gate before plugins (including `exact_cache`); exact-cache HITs now count toward per-key RPM limits.
- **F-04**: Default admin login rate-limiting and audit IP extraction to the socket peer IP (`ConnectInfo<SocketAddr>`); only trust `X-Forwarded-For` (parsed right-to-left) / `X-Real-IP` / `X-Forwarded-Proto` from explicitly configured `trusted_proxies` (or `RROUTER_TRUSTED_PROXIES`).
- **F-24**: Refuse startup without a strong `RROUTER_ADMIN_PASSWORD` (min 8 chars, not `rrouter-admin`) even on loopback binds, unless the explicit `--insecure-dev` CLI flag is passed on loopback.
- **F-25**: Disable automatic HTTP redirects (`reqwest::redirect::Policy::none()`) on upstream HTTP clients so `x-api-key`, `x-goog-api-key`, `authorization`, and custom auth headers cannot be leaked across hosts.
- **F-26**: Validate provider `base_url` (require `https://`; block loopback, private, link-local, and cloud metadata targets unless explicitly listed in `allowed_base_url_hosts` / `RROUTER_ALLOWED_BASE_URL_HOSTS`) and forbid `secret_ref` from referencing internal `RROUTER_*` environment variables.
- **F-42**: Validate provider and route configurations across TOML import, Admin API, and `rrouter check` (valid URLs, non-empty route targets, existing target providers, declared models, vision targets, duplicate IDs, and boot security checks).
- **F-18**: Classify upstream 401/403 errors (`InvalidKey`, `ModelAccessDenied`, `RegionRestricted`, `TemporaryForbidden`) so model/region/WAF 403s trigger per-model or key cooldowns instead of permanently disabling provider keys.
- **F-05**: Rewrite the multipart `model` form field on `/v1/audio/transcriptions` to the selected target model (preserving binary audio bytes) and resolve route names from the multipart body when query/header hints are omitted.
- **F-17**: Route all media endpoints (`/v1/embeddings`, `/v1/images/generations`, `/v1/audio/speech`, `/v1/audio/transcriptions`, `/v1/videos`) through `ProviderKeyPoolManager` with per-key failover, cooldown/auth-failure handling, per-key TPM/USD quota tracking, and `provider_key_id` log attribution.
- **F-19**: Resolve credentials for provider health probes and model fetches without consuming provider key pool RPM windows, pick counters, or rotation cursors.
- **F-32**: Stage SQLite backups/restores as `0600` files inside the DB data directory (not `/tmp`), stream HTTP backup downloads with automatic RAII cleanup on completion or disconnect, and validate backup schema version compatibility and master-key decryption read-only before applying restore.
- **F-27**: Derive master encryption keys with Argon2id (`enc:v2:` envelope with per-DB random salt + cached KDF) while keeping legacy SHA-256 (`enc:`) secrets readable, with automatic `0600` pre-migration backups and two-way reversible migration (`rrouter migrate-kdf [--rollback]`).
- **F-40**: Upgrade `rusqlite` (`0.32.1` → `0.44.0`) and `libsqlite3-sys` (`0.30.1` → `0.41.0`) to resolve `RUSTSEC-2026-0459`; evaluated `chrono` (`RUSTSEC-2026-0543` unmaintained advisory — deferred migration to `jiff`/`time` as non-vulnerability with wide public API impact, tracked in `audit/STATUS.md`).
- **F-09**: Resolve missing `functionResponse.name` in Gemini requests from matching prior `tool_use`/`tool_call` IDs instead of defaulting to `"tool"`.
- **F-10**: Assign unique indexed IDs (`call_<name>_<idx>`) to Gemini `functionCall` parts in request decoding and pair `functionResponse` parts FIFO by function name so duplicate calls do not collide.
- **F-35**: Sanitize Gemini tool `parameters` and `generationConfig.responseSchema` recursively (strip `$schema`, `additionalProperties`, unsupported `format` values like `uri`, inline local `$defs`/`definitions` `$ref`, and normalize nullable `type` arrays).
- **F-38**: Detect image `mimeType` for Gemini `fileData`/`inlineData` parts from data URIs, URL file extensions, and format query parameters instead of hardcoding `image/jpeg`.
- **F-11**: Handle OpenAI Responses `type: "reasoning"` input items without emitting empty `role: "user"` messages (skip empty summaries; attach non-empty reasoning summaries to assistant turns).
- **F-14**: Recognize both `reasoning_content` and OpenRouter-style `reasoning` fields in OpenAI Chat request, response, and streaming decoders.
- **F-29**: Normalize streaming usage ordering so OpenAI SSE emits a single merged usage chunk after final content/finish_reason (right before `[DONE]`) instead of mid-stream or duplicate Gemini usage chunks.
- **F-13**: Buffer concurrent interleaved parallel tool calls in `AnthropicStreamEncoder` so Anthropic SSE content blocks always open, receive deltas, and close strictly sequentially without emitting deltas to stopped blocks.
- **F-30**: Merge consecutive same-role messages (such as multiple OpenAI `role: "tool"` results) into a single Anthropic `user` message with multiple content blocks.
- **F-22**: Make default Anthropic `max_tokens` configurable via `BootConfig.default_anthropic_max_tokens` (`RROUTER_DEFAULT_ANTHROPIC_MAX_TOKENS`) and per-provider `ProviderConfig.default_max_tokens`, and emit `x-rrouter-defaulted-max-tokens` response header whenever the default is applied.
- **F-08**: Add a dedicated 4-connection read-only SQLite pool (`SqliteReadPool`), 5-second analytics TTL cache, and async `call_async` store methods across all server/plugin request paths so heavy queries no longer block Tokio worker threads or stall `/healthz` and `/admin/api/me`.
- **F-21**: Replace per-scrape 30-day SQLite aggregate queries in `/metrics` with lock-free monotonic in-memory atomic counters (`RuntimeMetrics`) and emit valid, properly grouped Prometheus `# HELP`/`# TYPE` declarations for every metric family.
- **F-20**: Add per-key deduplication (60s cooldown) and global sliding-window rate limiting (20 alerts/min) in `AlertDispatcher`, and introduce typed `Fault::budget_exceeded` (`code = "budget_exceeded"`) instead of fragile message substring matching.
- **F-28**: Replace the unbounded sticky-session `HashMap` in `RoutingEngine` with a bounded `StickySessionMap` (hard cap 4,096 entries, TTL clamped to 10s–24h, expired pruning plus LRU eviction).
- **F-39**: Preserve commas inside quoted, tab-delimited, and key-prefixed secrets in `parse_bulk`, and enforce hard bulk-import limits (`MAX_BULK_IMPORT_BYTES = 512 KiB`, `MAX_BULK_IMPORT_LINES = 1000`) via `parse_bulk_checked` on preview and import endpoints.
- **F-23**: Add a native `rrouter healthcheck` CLI subcommand (respecting `PORT`, without opening SQLite) and replace the broken dash-incompatible `/dev/tcp` healthcheck in `Dockerfile` and `docker-compose.yml`.
- **F-31**: Split oversized `routing.rs` into `routing/{mod,state,resolve,chat,stream}.rs` and `store.rs` into `store/{mod,config_crud,keys_sessions,analytics,state}.rs` by responsibility with zero behavioral or API changes.
- **F-41**: Pin Rust toolchain (`1.101.0`) and Docker base images (`node:22.14.0-bookworm-slim`, `rust:1.101.0-slim-bookworm`, `debian:12.10-slim`), enforce `--locked` cargo builds and strict `npm ci`, expand `.github/workflows/ci.yml` with UI lint/test, `cargo audit`, and Docker build jobs, and add `.github/dependabot.yml`.
- **U-04**: Add ESLint, Vitest + Testing Library + `axe-core`, `motion`, and strict `typecheck`/`lint`/`test` scripts in `ui/package.json` enforced without `--if-present` in `.github/workflows/ci.yml`.
- **U-01**: Handle HTTP 401 globally in `api.ts` (clearing CSRF state and returning to `LoginPage` with session-expired notice) and surface `request_id` on 5xx error responses.
- **U-08**: Switch `App.tsx` `refreshAll` to `Promise.allSettled` with non-destructive partial-refresh warnings so saved mutations are never misreported as failed when a secondary refresh query errors.
- **U-02**: Replace truncated key prefixes in `CliToolsPage` snippets with explicit `<YOUR_RROUTER_KEY>` placeholders or an opt-in freshly created session raw key.
- **U-07**: Verify `navigator.clipboard.writeText` and `document.execCommand('copy')` results in `CopyButton`; on failure, show an alert and auto-select a read-only fallback field for manual copy instead of falsely reporting success.
- **U-03**: Add `useControlledPolling` with tab-visibility pause, immediate refresh on tab focus/return, exponential error backoff (15s to 120s), and visible "Updated" indicator in the sidebar.
- **U-06**: Replace naive `EventSource` error handling in `LogsPage` with controlled exponential backoff reconnect (1s to 30s), visible disconnect reason diagnosis (offline, 401 session expiry, 5xx), and manual reconnect control.
- **U-05**: Add `useFocusTrap` (Tab/Shift+Tab containment, `Escape` close, and focus restoration to trigger) across `Modal`, `TraceDrawer`, `CommandPalette`, and mobile `More` sheet, wire explicit `<label htmlFor>` associations across forms, and enforce zero serious/critical `axe-core` violations in tests.
- **U-09**: Split monolithic `RoutesPage.tsx` (1,266 lines) into `pages/routes/{RouteEditorModal,RouteSimulatorCard,PricesSection,ModelFlagsSection}.tsx` and `ProvidersPage.tsx` (1,284 lines) into `pages/providers/{ProviderListCard,ProviderKeyPoolCard,ProviderEditorModal,KeyPoolModals}.tsx` with full component and axe tests.

## v0.5.0 (2026-12-22)

Initial full implementation of **rrouter (Riel Router)** covering ROADMAP Stages 1–10 (v0.1 through v0.5), built as a single-binary multi-crate Rust workspace with an embedded React + Vite + Tailwind Web UI.

### Architecture & Core (`rrouter-core`, `rrouter-store`)
- Zero-I/O provider-neutral conversation & media models (`ChatRequest`, `StreamEvent`, `AssembledResponse`, saturating `Usage` + monotonic `Totals`, `Fault`/`FaultKind`).
- Compiled-in `Plugin` trait (`on_client`, `on_provider`, `on_provider_end`, `on_client_end`, LIFO `OutputFilter`) and `CredentialSource` trait (ready for future `rrouter-oauth` crate behind feature flag).
- Bundled SQLite (`rusqlite`) with WAL mode, migrations, lock-free atomic hot reload (`ArcSwap<ConfigSnapshot>`), `env:` and AES-256-GCM encrypted secrets (`RROUTER_MASTER_KEY`), SHA-256 hashed client keys with constant-time comparison (`subtle`), bounded async batch log writer with `dropped_logs` counter, 90-day retention, vision cache, responses state, video jobs, and TOML export/import.

### Universal Hub-and-Spoke Formats & Upstream (`rrouter-formats`, `rrouter-upstream`)
- Bidirectional request, response, and stateful SSE streaming codecs for **OpenAI Chat**, **Anthropic Messages**, **OpenAI Responses**, and **Google Gemini**, plus multimodal media codecs.
- Preserves unrecognized `extra` fields on same-format passthrough; emits SSE keepalive comments on long pauses.
- 9Router-aligned streaming policy: no total stream duration cap, configurable per-provider connect (15s), first-chunk (200s), and idle inter-chunk (360s) timeouts, and immediate upstream cancellation on client disconnect or hedge loss.

### Plugins & Traffic Control (`rrouter-plugins`)
- **Routing**: Named role routes, glob matching (`wildmatch`), direct `provider/model`, `ordered`/`cheapest`/`fastest` (EWMA TTFB with unmeasured exploration), retry with exponential backoff + jitter, fallback chains, per-provider cooldown honoring `Retry-After`, 401/403 misconfiguration marking, optional hedging (default off, logs `hedge_lost`), global concurrency semaphore, and per-key RPM + concurrency rate limiter.
- **Vision Adapter**: Automatic image-to-text translation (`describe` & `ocr` modes) for non-vision models, SQLite SHA-256 caching, vision-model fallback, native-vision target preference, explicit `vision_adapter_failed` error on total failure, and free-tier privacy warnings surfaced in Admin API/UI.
- **Pricing, Request Log & Responses State**: Token-based USD cost estimation (never guessed), non-blocking metadata-only logging + live SSE ring buffer, explicit `x-session-id` + sliding-window heuristic task grouping, and opt-in OpenAI Responses `previous_response_id` state.

### Server, Multimodal, Embedded UI & CLI (`rrouter-server`, `rrouter`, `ui/`)
- Public AI & multimodal endpoints: `/v1/chat/completions`, `/v1/messages`, `/v1/responses`, `/v1beta/models/{*model_action}`, `/v1/models`, `/v1beta/models`, `/v1/embeddings`, `/v1/images/generations`, `/v1/audio/speech` (binary streaming), `/v1/audio/transcriptions` (streaming multipart upload with concurrency & size caps), `/v1/videos` async job lifecycle, `/healthz`.
- Public bind security rule refusing startup on non-loopback addresses when zero active client keys exist.
- Admin API (`/admin/api/*`) protected by `HttpOnly; SameSite=Strict` cookie sessions + constant-time CSRF header checks.
- Embedded React + Vite + Tailwind Web UI (`/ui/`) covering Overview & Charts, Live Log SSE & Task Grouping, Providers, Routes & Vision Adapter, Keys & Profiles (one-time key modal), Pricing & Flags, and TOML Backup.
- CLI (`serve`, `check`, `key create|list|revoke`, `export`, `import`), example Guardrail & PII plugins (`examples/plugins`), load tester (`tools/loadtest`), Railway-ready multi-stage `Dockerfile`, and GitHub Actions CI.

### Verification
- `cargo fmt --all -- --check`: clean
- `cargo clippy --workspace --all-targets --all-features -- -D warnings`: 0 warnings, 0 errors (`unsafe_code = "forbid"`)
- `cargo test --workspace --all-targets --all-features`: all unit, golden cross-format, and full HTTP E2E tests passed
- `npm --prefix ui run build`: TypeScript + Vite production bundle clean
