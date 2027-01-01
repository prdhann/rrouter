# Changelog

All notable changes to **rrouter** are documented in this file.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [0.7.0] - 2027-01-01

First public open-source release under `AGPL-3.0-only`.

### Added
- **Universal format translation:** Bidirectional codecs for OpenAI Chat (`/v1/chat/completions`), Anthropic Messages (`/v1/messages`), OpenAI Responses (`/v1/responses`), Google Gemini (`/v1beta/models/*`), and model listing endpoints.
- **Multimodal endpoints & Vision Adapter:** Support for embeddings, image generation, streaming TTS, streaming multipart STT transcription, and async video jobs (`/v1/videos`), plus automatic image description/OCR bridging with SHA-256 SQLite caching.
- **Multi-key pools & routing strategies:** Named routes, glob patterns, direct `provider/model`, tiered fallback chains, `ordered` / `cheapest` / `fastest` (EWMA TTFB) selection, optional hedging, bounded sticky sessions, and per-model/key cooldowns honoring `Retry-After`.
- **Observability & operations:** Dedicated 4-connection SQLite read pool plus async write worker, monotonic Prometheus counters at `/metrics`, optional OTLP trace export, deduplicated Webhook and Telegram alerts, hot `backup`/`restore`, and native `rrouter healthcheck`.
- **Embedded React 19 admin UI (`/ui/`):** English-only interface with live directional routing topology (desktop diagram and mobile Flow/List tree), active provider highlighting with inline Key Pool switcher tabs and swap shimmer, simplified Add/Edit Provider form (`OpenAI-compatible` / `Anthropic-compatible`, empty default models, `Fetch /models`), pure-CSS `Signal Flow` SVG loader and tab-switch skeleton transitions, custom dropdowns, trace drawer with cURL repro, controlled polling, SSE backoff reconnect, focus-trapped modals, and thin dark-glass desktop scrollbars.
- **CI & container hardening:** Pinned Rust `1.101.0` and Node.js `24` across GitHub Actions and multi-stage `Dockerfile`, with locked UI, Rust, `cargo audit`, and container smoke-test jobs.

### Changed
- Relicensed the workspace to **`AGPL-3.0-only`** (`LICENSE`).
- Split monolithic `routing.rs`, `store.rs`, `RoutesPage.tsx`, and `ProvidersPage.tsx` into focused modules.
- Replaced legacy per-scrape `/metrics` SQLite aggregation with lock-free in-memory counters.
- Upgraded `rusqlite` (`0.32.1` to `0.44.0`) and `libsqlite3-sys` (`0.30.1` to `0.41.0`) to clear `RUSTSEC-2026-0459`.
- Switched mobile bottom dock positions so `Usage` sits directly in the dock and `Logs & Audit` moves into the `More` sheet.

### Security
- **Argon2id encryption (`enc:v2:`):** Derived master keys using Argon2id with per-DB random salts, automatic `0600` pre-migration backups, and reversible `rrouter migrate-kdf [--rollback]`.
- **SSRF & redirect protection:** Connect-time DNS IP validation blocking loopback, RFC1918, link-local/metadata (including Oracle `192.0.0.0/24`), CGNAT, IPv4-mapped IPv6, and NAT64 unless allowlisted; disabled HTTP redirects on API clients and stripped auth headers on media redirects; disabled implicit `HTTP_PROXY`/`HTTPS_PROXY` bypasses.
- **Budget & disconnect accounting:** Atomic in-memory reservations with RAII `Drop` guards and detached upstream completion billing across chat, stream early-abort, and media endpoints so client disconnects cannot bypass token or USD limits.
- **Admin hardening:** Strong `RROUTER_ADMIN_PASSWORD` requirement on all binds (`--insecure-dev` opt-in on loopback), `ConnectInfo` peer IP extraction with trusted-proxy `X-Forwarded-For`/`X-Forwarded-Proto` handling, `RROUTER_COOKIE_SECURE` support, forbidden `env:RROUTER_*` secret references, and strict SQLite restore validation.
- **Input & stream safety:** Strict path validation and percent-encoding for Gemini/video identifiers, bounded upstream bodies, SSE line/frame caps, bulk-import size/line limits, and suppression of fake completion frames after mid-stream errors.

### Fixed
- Preserved `tool_result` ordering and embedded images across all four wire formats, sanitized Gemini tool/response schemas, prevented parallel tool-call interleaving in Anthropic SSE, and normalized prompt-cache and reasoning token accounting.
- Eliminated stale key flicker when switching providers, dropdown background bleed-through, mobile bottom dock overlap, and Chromium 121+ custom scrollbar override conflicts.
- Prevented global HTTP 401 session expiration and secondary refresh failures from masking successful saves in the admin UI.

## [0.5.0] - 2026-12-22

Initial internal full-stack implementation covering Stages 1–10: zero-I/O core, multi-format codecs, streaming engine, SQLite store, plugin pipeline, multimodal endpoints, CLI, and embedded Web UI.
