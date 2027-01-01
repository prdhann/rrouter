# rrouter (Riel Router) — v0.7.0

**Website:** [rrouter.cv](https://rrouter.cv)

**rrouter** is a single-binary Rust AI gateway for personal, team, and agentic deployments. Any client speaking **OpenAI Chat**, **Anthropic Messages**, **OpenAI Responses**, or **Google Gemini** can call any configured upstream provider through a neutral event core, compiled-in plugin pipeline, traffic controller, vision adapter, multimodal transport, and embedded React Web UI (`/ui/`).

## What's in v0.7.0

- **Universal Hub-and-Spoke Formats**: OpenAI Chat (`/v1/chat/completions`), Anthropic Messages (`/v1/messages`), OpenAI Responses (`/v1/responses` with per-key `previous_response_id` state), Gemini (`/v1beta/models/{model}:generateContent` & `:streamGenerateContent`), and `/v1/models` + `/v1beta/models`.
- **Resilient Long-Stream Transport**: No hard total stream timeout; per-provider connect, first-chunk, and idle inter-chunk timeouts; SSE keepalive comments; instant upstream cancellation and `client_disconnect` billing on mid-stream or early client aborts; UTF-8 multi-byte chunk safety.
- **Traffic Control & Key Pools**: Named routes, glob patterns, direct `provider/model`, tiered fallback chains, exponential backoff retry, per-provider & per-model key cooldowns honoring `Retry-After`, strategies (`ordered`, `cheapest`, `fastest` EWMA TTFB), optional hedging (logs `hedge_lost`), bounded sticky sessions, exact response cache, and tool output compression.
- **Vision Adapter**: Automatically translates images—both top-level `ContentPart::Image` and `ContentPart::ToolResult.images`—via configured vision targets (`describe` / `ocr`) when a target model lacks native vision, with SQLite SHA-256 caching, vision-target fallback, and full client token/USD billing.
- **Multimodal Endpoints**: Embeddings (`/v1/embeddings`), Image generation (`/v1/images/generations`), streaming Speech TTS (`/v1/audio/speech`), streaming multipart Transcriptions (`/v1/audio/transcriptions`), and async Video jobs (`/v1/videos`, `/v1/videos/{id}`, `/v1/videos/{id}/content` with safe auth-stripped, SSRF-validated redirects).
- **Budgeting & Concurrency Accounting**: Per-key daily/monthly USD & token limits, 60s sliding-window TPM/RPM limits, per-provider-key USD quotas, atomic in-flight reservations released deterministically via RAII `Drop` guards (including aborts and panics), and accurate prompt-cache / cache-write pricing.
- **Security Hardening**:
  - `RROUTER_MASTER_KEY` uses **Argon2id + AES-256-GCM** (`enc:v2:`) with automatic pre-migration backups and reversible `rrouter migrate-kdf [--rollback]` CLI.
  - **SSRF Protection**: `url`-crate canonical URL parsing + connect-time DNS IP validation (`SsrfSafeResolver`) blocking loopback, RFC1918, link-local/metadata, CGNAT, IPv4-mapped IPv6, and NAT64 (`64:ff9b::/96`), unless explicitly allowlisted via `RROUTER_ALLOWED_BASE_URL_HOSTS`.
  - **No Credential Leaks**: Global `Policy::none()` on API/chat clients; media binary redirects strip all auth/custom headers and re-validate every redirect hop.
  - **Admin Auth & Rate Limiting**: HttpOnly session cookies + CSRF header, strong `RROUTER_ADMIN_PASSWORD` policy on all binds (`--insecure-dev` opt-in for local dev), `ConnectInfo` + trusted-proxy `X-Forwarded-For` parsing, and public-bind refusal without active client keys.
- **Operations & Observability**: Non-blocking SQLite read pool + async write worker + bounded live log ring, Prometheus `/metrics` with monotonic counters, optional OTLP trace export, deduped/rate-limited Webhook & Telegram alerts, hot SQLite `backup`/`restore` (with master-key verification across keys and alert tokens), and built-in `rrouter healthcheck`.
- **Embedded Admin UI v0.7 (`/ui/`)**: React 19 + TypeScript + Motion (`motion/react`), collapsible floating glass sidebar + mobile dock, live routing topology overview, trace drawer with cURL repro (`<YOUR_RROUTER_KEY>`), controlled tab-aware polling, SSE backoff reconnect, focus-trapped modals/drawers, and full ESLint + Vitest + axe-core test suite.

## Quick Start

```bash
# 1. Build UI and Rust binary (Rust 1.101.0 pinned in rust-toolchain.toml)
npm --prefix ui ci && npm --prefix ui run build
cargo build --release --locked -p rrouter

# 2. Import sample providers & routes (optional)
./target/release/rrouter import config.example.toml

# 3. Create your first client API key (raw key shown once)
./target/release/rrouter key create --name mcp-vps --rpm 120 --max-concurrency 8

# 4. Validate config & secret references
./target/release/rrouter check

# 5. Start the server (UI at http://127.0.0.1:8080/ui/)
RROUTER_ADMIN_USER=admin \
RROUTER_ADMIN_PASSWORD='change-me-strong-password' \
RROUTER_MASTER_KEY='change-me-master-key' \
./target/release/rrouter serve
```

> **Local / Ollama providers**: Plaintext `http://` and loopback/private targets are blocked by default. To allow local providers (e.g. Ollama on `127.0.0.1:11434`), set `RROUTER_ALLOWED_BASE_URL_HOSTS=127.0.0.1,localhost`.

## Key Environment Variables

| Variable | Purpose |
|---|---|
| `RROUTER_BIND` | Bind address (default `127.0.0.1:8080`) |
| `RROUTER_DB_PATH` | SQLite database path (default `rrouter.db`) |
| `RROUTER_ADMIN_USER` / `RROUTER_ADMIN_PASSWORD` | Admin dashboard credentials (strong password required; use `--insecure-dev` for local dev without one) |
| `RROUTER_MASTER_KEY` | Enables Argon2id + AES-256-GCM encryption for stored provider keys & alert tokens |
| `RROUTER_ALLOWED_BASE_URL_HOSTS` | Comma-separated allowlist of hostnames, IPs, or CIDRs exempt from SSRF/HTTPS blocking (e.g. `127.0.0.1,10.0.0.0/8`) |
| `RROUTER_TRUSTED_PROXIES` | Comma-separated proxy IPs/CIDRs trusted for `X-Forwarded-For` client IP extraction |
| `RROUTER_OTLP_ENDPOINT` | Optional OTLP HTTP endpoint for span export |

## CLI Subcommands

- `rrouter serve [--allow-unauthenticated-local] [--insecure-dev]` — Run gateway + embedded UI
- `rrouter check` — Validate config, routes, and secret references
- `rrouter healthcheck [--url ...]` — Probe `/healthz` (used by Docker `HEALTHCHECK`)
- `rrouter key ...` — Create, list, revoke, and configure client API keys
- `rrouter provider-key ...` — Manage multi-key pools (import, enable, disable, delete, test)
- `rrouter export` / `rrouter import` — Export/import TOML configuration
- `rrouter backup <file>` / `rrouter restore <file>` — Hot SQLite backup and verified restore
- `rrouter migrate-kdf [--rollback]` — Migrate encrypted secrets between legacy SHA-256 (`enc:`) and Argon2id (`enc:v2:`)

## Deployment (Docker / Railway)

1. Use the multi-stage `Dockerfile` (non-root user, built-in `rrouter healthcheck`).
2. Attach a persistent volume at `/data` (`RROUTER_DB_PATH=/data/rrouter.db`).
3. Set `RROUTER_ADMIN_USER`, `RROUTER_ADMIN_PASSWORD`, `RROUTER_MASTER_KEY`, and any `env:` provider keys.
4. Create at least one active client key before binding publicly (`0.0.0.0:$PORT`).
5. Health check path: `/healthz` (returns `{"status":"ok","service":"rrouter","version":"0.7.0",...}`).

## Workspace Layout

- `crates/rrouter-core`: Zero-I/O neutral conversation/media models, `StreamEvent`, `Fault`, `Plugin`, SSRF URL/IP validators.
- `crates/rrouter-formats`: Bidirectional codecs for OpenAI Chat, Anthropic, OpenAI Responses, Gemini, and media.
- `crates/rrouter-upstream`: Shared `reqwest` client, `SsrfSafeResolver`, streaming timeout/keepalive engine, safe media redirects.
- `crates/rrouter-store`: Bundled SQLite (`rusqlite`), WAL migrations (v5), read pool + async write worker, `ArcSwap` hot reload, Argon2id/AES-256-GCM cipher, backup/restore, vision cache, responses state, video jobs.
- `crates/rrouter-plugins`: Built-in plugins (`budget`, `routing`, `vision_adapter`, `pricing`, `request_log`, `responses_state`, `exact_cache`, `compression`, `credentials`, `key_runtime`).
- `crates/rrouter-server`: Axum router, public AI + multimodal endpoints, Admin REST API + Live Log SSE, Prometheus metrics, alerts, `rust-embed` UI.
- `crates/rrouter`: CLI binary.
- `ui/`: React 19 + TypeScript + Vite + Tailwind + Motion admin dashboard.
- `examples/plugins` & `tools/loadtest`: Example plugins and load generator.

## License

Licensed under the **GNU Affero General Public License v3.0 (AGPL-3.0-only)** — see [`LICENSE`](LICENSE) for full terms.

Copyright (C) 2026–2027 Pratama Ramadhanu (`prdhann`).
