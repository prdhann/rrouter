<div align="center">

<img src="ui/public/app-icon.svg" width="84" alt="rrouter logo" />

# rrouter

Single-binary Rust AI gateway for routing, protocol translation, key pools, budgets, and live tracing across OpenAI, Anthropic, Gemini, and custom endpoints.

[![CI](https://github.com/prdhann/rrouter/actions/workflows/ci.yml/badge.svg)](https://github.com/prdhann/rrouter/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/tag/prdhann/rrouter?label=release&color=e86f3a)](https://github.com/prdhann/rrouter/releases)
[![License](https://img.shields.io/badge/license-AGPL--3.0--only-18181b)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.101-e86f3a?logo=rust&logoColor=white)](rust-toolchain.toml)
[![Website](https://img.shields.io/badge/website-rrouter.cv-18181b)](https://rrouter.cv)

[Quick Start](#quick-start) · [Usage](#usage) · [Features](#features) · [Configuration](#configuration) · [Docker](#docker) · [CLI](#cli) · [Development](#development)

</div>

---

Point **Claude Code**, **Codex**, **Cursor**, **Cline**, or any OpenAI, Anthropic, or Gemini client at one local or self-hosted endpoint. **rrouter** (*Riel Router*) handles format translation, multi-key rotation, tiered fallbacks, token/USD budgets, vision bridging, and live request observability from a single binary with an embedded React admin dashboard at `/ui/`.

<p align="center">
  <img src=".github/assets/overview.png" alt="rrouter Gateway Overview dashboard" width="100%" />
</p>

## Features

- **Universal format translation:** Hub-and-spoke codecs across `/v1/chat/completions`, `/v1/messages`, `/v1/responses` (with `previous_response_id` state), `/v1beta/models/*`, and model listings.
- **Resilient long streaming:** No hard total stream timeout; per-provider connect, first-chunk, and idle inter-chunk timeouts, SSE keepalives, UTF-8 multi-byte chunk safety, and instant upstream cancellation on client disconnect.
- **Traffic control & key pools:** Named routes, glob rules, direct `provider/model`, tiered fallback chains, `ordered` / `cheapest` / `fastest` (EWMA TTFB) strategies, optional hedging, bounded sticky sessions, and cooldowns honoring `Retry-After`.
- **Vision adapter & multimodal:** Automatically describes or OCRs images (including tool-result images) for text-only models with SHA-256 SQLite caching. Also proxies embeddings, images, streaming TTS, streaming STT transcription, and async video jobs (`/v1/videos`).
- **Budgets & metering:** Per-key daily/monthly USD and token caps, 60-second sliding RPM/TPM windows, per-provider-key quotas, prompt-cache pricing, and RAII in-flight reservation guards.
- **Security by default:** Argon2id + AES-256-GCM encryption (`enc:v2:`), connect-time SSRF DNS blocking, `Policy::none()` upstream redirects, HttpOnly + CSRF admin sessions, and strong password enforcement.
- **Operations & embedded UI:** Non-blocking SQLite read pool plus async write worker, Prometheus `/metrics`, optional OTLP tracing, Webhook & Telegram alerts, hot `backup`/`restore`, `rrouter healthcheck`, and a lightweight React 19 dashboard with live directional routing topology on desktop and mobile.

## Architecture

```mermaid
flowchart LR
  subgraph Clients["Clients (any format)"]
    C1["OpenAI Chat / Responses"]
    C2["Anthropic Messages"]
    C3["Google Gemini"]
  end

  subgraph Core["rrouter (single binary)"]
    direction TB
    P["Auth · Rate Limit · Budget · Exact Cache"]
    R["Routing · Key Pool · Fallback · Hedging"]
    V["Vision Adapter · Pricing · Live Trace"]
    UI["Embedded Web UI (/ui/)"]
  end

  subgraph Upstreams["Upstreams"]
    U1["OpenAI / DeepSeek / Groq / xAI"]
    U2["Anthropic / OpenRouter"]
    U3["Gemini / Ollama / Custom"]
  end

  Clients --> Core --> Upstreams
```

## Requirements

- **Rust `1.101.0`** (pinned in [`rust-toolchain.toml`](rust-toolchain.toml))
- **Node.js `24+`** and `npm` (for building the embedded UI)
- Or **Docker** (no local Rust/Node toolchain needed)

## Quick Start

```bash
# 1. Build the embedded UI and single Rust binary
npm --prefix ui ci && npm --prefix ui run build
cargo build --release --locked -p rrouter

# 2. (Optional) Import sample providers and routes
./target/release/rrouter import config.example.toml

# 3. Create your first client API key (raw key is printed once)
./target/release/rrouter key create --name dev --rpm 120 --max-concurrency 8

# 4. Validate config and start the gateway
./target/release/rrouter check
RROUTER_ADMIN_USER=admin \
RROUTER_ADMIN_PASSWORD='change-me-strong-password' \
RROUTER_MASTER_KEY='change-me-master-key' \
./target/release/rrouter serve
```

Verify the server is running:

```bash
curl -s http://127.0.0.1:8080/healthz
```

Expected response:

```json
{
  "status": "ok",
  "service": "rrouter",
  "version": "0.7.0",
  "snapshot_version": 1,
  "active_keys": 1,
  "dropped_logs": 0
}
```

Open **`http://127.0.0.1:8080/ui/`** to sign in, add upstream providers, configure routes, inspect live logs, and copy ready-to-use CLI snippets.

> **Local / Ollama providers:** Plaintext `http://` and loopback/private IP targets are blocked by default for SSRF protection. Allow them explicitly with:
> ```bash
> RROUTER_ALLOWED_BASE_URL_HOSTS=127.0.0.1,localhost
> ```

## Usage

### cURL (OpenAI Chat format)

```bash
curl -s http://127.0.0.1:8080/v1/chat/completions \
  -H "Authorization: Bearer <YOUR_RROUTER_KEY>" \
  -H "Content-Type: application/json" \
  -d '{
    "model": "coding-main",
    "messages": [{"role": "user", "content": "Say hello in one sentence."}]
  }'
```

### OpenAI SDK (JavaScript / TypeScript)

```ts
import OpenAI from "openai";

const client = new OpenAI({
  baseURL: "http://127.0.0.1:8080/v1",
  apiKey: process.env.RROUTER_CLIENT_KEY,
});

const res = await client.chat.completions.create({
  model: "coding-main",
  messages: [{ role: "user", content: "Summarize this diff." }],
});
console.log(res.choices[0].message.content);
```

### Claude Code / Anthropic Clients

```bash
export ANTHROPIC_BASE_URL="http://127.0.0.1:8080"
export ANTHROPIC_AUTH_TOKEN="<YOUR_RROUTER_KEY>"
```

All requests work against any configured route or direct `provider/model` target, regardless of the upstream provider's native API format.

## Docker

```bash
docker build -t rrouter:v0.7.0 .
docker run -d --name rrouter \
  -p 8080:8080 \
  -v rrouter-data:/data \
  -e RROUTER_DB_PATH=/data/rrouter.db \
  -e RROUTER_ADMIN_USER=admin \
  -e RROUTER_ADMIN_PASSWORD='change-me-strong-password' \
  -e RROUTER_MASTER_KEY='change-me-master-key' \
  rrouter:v0.7.0
```

Health check probe: `GET /healthz` (also used by the built-in `rrouter healthcheck` command inside the container). Create at least one active client key before exposing the gateway publicly.

## Configuration

| Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `RROUTER_BIND` | No | `127.0.0.1:8080` | HTTP bind address |
| `RROUTER_DB_PATH` | No | `./data/rrouter.db` | SQLite database file path |
| `RROUTER_ADMIN_USER` | No | `admin` | Admin dashboard username |
| `RROUTER_ADMIN_PASSWORD` | Yes* | — | Admin password (min 8 chars, not `rrouter-admin`). *Skip only with `--insecure-dev` on loopback. |
| `RROUTER_MASTER_KEY` | Recommended | — | Enables Argon2id + AES-256-GCM encryption for stored keys and alert tokens |
| `RROUTER_ALLOWED_BASE_URL_HOSTS` | No | empty | Comma-separated hostnames, IPs, or CIDRs exempt from SSRF/HTTPS blocking |
| `RROUTER_ALLOWED_WEBHOOK_HOSTS` | No | empty | Allowlist for outbound webhook alert URLs |
| `RROUTER_TRUSTED_PROXIES` | No | empty | Proxy IPs/CIDRs trusted for `X-Forwarded-For` / `X-Forwarded-Proto` |
| `RROUTER_COOKIE_SECURE` | No | auto | Force `Secure` flag on session cookies behind TLS termination |
| `RROUTER_DEFAULT_ANTHROPIC_MAX_TOKENS` | No | provider/system default | Default `max_tokens` applied when omitted on Anthropic requests |
| `RROUTER_METRICS_TOKEN` | No | — | Bearer token protecting `/metrics` on public binds |
| `RROUTER_OTLP_ENDPOINT` | No | — | Optional OTLP HTTP endpoint for trace export |

## CLI

| Command | Description |
| --- | --- |
| `rrouter serve` | Start gateway and embedded UI (`--allow-unauthenticated-local`, `--insecure-dev`) |
| `rrouter check` | Validate config, routes, and secret references |
| `rrouter healthcheck [--url ...]` | Probe `/healthz` (respects `RROUTER_BIND` and `PORT`) |
| `rrouter key ...` | Create, list, revoke, and configure client API keys |
| `rrouter provider-key ...` | Manage multi-key pools (import, enable, disable, delete, test) |
| `rrouter export` / `rrouter import` | Export or import TOML configuration |
| `rrouter backup <file>` / `rrouter restore <file>` | Hot SQLite backup and verified restore |
| `rrouter migrate-kdf [--rollback]` | Migrate encrypted secrets between legacy SHA-256 (`enc:`) and Argon2id (`enc:v2:`) |

## Development

```bash
# Rust checks
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace --all-targets --all-features

# UI checks
npm --prefix ui ci
npm --prefix ui run typecheck
npm --prefix ui run lint
npm --prefix ui run test
npm --prefix ui run build
```

<details>
<summary><strong>Workspace layout</strong></summary>

- `crates/rrouter-core` — Zero-I/O neutral conversation/media models, `StreamEvent`, `Fault`, `Plugin`, SSRF validators.
- `crates/rrouter-formats` — Bidirectional codecs for OpenAI Chat, Anthropic, OpenAI Responses, Gemini, and media.
- `crates/rrouter-upstream` — Shared `reqwest` client, `SsrfSafeResolver`, streaming timeout/keepalive engine, safe media redirects.
- `crates/rrouter-store` — Bundled SQLite (`rusqlite`), WAL migrations, read pool + async write worker, `ArcSwap` hot reload, Argon2id/AES-256-GCM cipher, backup/restore, caches.
- `crates/rrouter-plugins` — Built-in plugins (`budget`, `routing`, `vision_adapter`, `pricing`, `request_log`, `responses_state`, `exact_cache`, `compression`, `credentials`, `key_runtime`).
- `crates/rrouter-server` — Axum router, public AI + multimodal endpoints, Admin REST API + Live Log SSE, Prometheus metrics, alerts, `rust-embed` UI.
- `crates/rrouter` — CLI binary.
- `ui/` — React 19 + TypeScript + Vite + Tailwind + Motion admin dashboard.
- `examples/plugins` & `tools/loadtest` — Example plugins and load generator.

</details>

## Contributing & Security

- **Bug reports & feature requests:** Open an issue in [GitHub Issues](https://github.com/prdhann/rrouter/issues).
- **Pull requests:** Keep changes focused and make sure all Rust and UI checks listed under [Development](#development) pass before opening a PR.
- **Security disclosures:** Please do not publish live credentials or exploit details in public issues.

## License

Licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)**. See [`LICENSE`](LICENSE) for the full text.
