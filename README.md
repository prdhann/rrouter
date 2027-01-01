<div align="center">

<img src="ui/public/app-icon.svg" width="84" alt="rrouter logo" />

# rrouter

**One lightweight Rust binary to route, translate, meter, and observe all your AI APIs.**

[![CI](https://github.com/prdhann/rrouter/actions/workflows/ci.yml/badge.svg)](https://github.com/prdhann/rrouter/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/tag/prdhann/rrouter?label=release&color=e86f3a)](https://github.com/prdhann/rrouter/releases)
[![License](https://img.shields.io/badge/license-AGPL--3.0--only-zinc)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.101-e86f3a?logo=rust&logoColor=white)](rust-toolchain.toml)
[![Website](https://img.shields.io/badge/website-rrouter.cv-18181b)](https://rrouter.cv)

[Quick Start](#quick-start) · [Features](#features) · [Architecture](#architecture) · [Docker](#docker) · [CLI](#cli) · [Configuration](#environment-variables)

</div>

---

**rrouter** (*Riel Router*) is a self-hosted, single-binary AI gateway built in Rust with an embedded React admin dashboard. Point **Claude Code**, **Codex**, **Cursor**, **Cline**, or any **OpenAI / Anthropic / Gemini** client at one endpoint — rrouter handles protocol translation, key rotation, fallback chains, budgets, vision bridging, and live request tracing.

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

## Features

| Area | What you get |
| --- | --- |
| **Universal translation** | Hub-and-spoke codecs across `/v1/chat/completions`, `/v1/messages`, `/v1/responses`, `/v1beta/models/*`, and model listings. |
| **Resilient streaming** | No hard total stream timeout; per-provider connect, first-chunk, and idle inter-chunk timeouts, SSE keepalives, UTF-8 chunk safety, and instant upstream cancellation on client abort. |
| **Routing & key pools** | Named routes, glob rules, direct `provider/model`, tiered fallback chains, `ordered` / `cheapest` / `fastest` (EWMA TTFB) strategies, optional hedging, sticky sessions, and cooldowns honoring `Retry-After`. |
| **Vision adapter** | Automatically describes or OCRs images (including tool-result images) for text-only models, with SHA-256 SQLite caching and fallback targets. |
| **Multimodal endpoints** | Embeddings, image generation, streaming TTS, streaming multipart transcription, and async video jobs (`/v1/videos`). |
| **Budgets & quotas** | Per-key daily/monthly USD & token caps, 60s sliding RPM/TPM windows, per-provider-key quotas, prompt-cache pricing, and RAII in-flight reservation guards (including disconnects). |
| **Security by default** | Argon2id + AES-256-GCM secret storage (`enc:v2:`), connect-time SSRF DNS blocking, `Policy::none()` API redirects, HttpOnly + CSRF admin sessions, and strong password enforcement. |
| **Observability & ops** | Non-blocking SQLite read pool + async write worker, Prometheus `/metrics`, optional OTLP tracing, Webhook & Telegram alerts, hot `backup`/`restore`, and `rrouter healthcheck`. |
| **Embedded dashboard** | Fast React 19 UI at `/ui/` with live directional routing topology (desktop & mobile Flow tree), key pool switcher, trace drawer with cURL repro, and zero-bloat CSS animations. |

## Quick Start

> Requirements: **Rust 1.101** (pinned in [`rust-toolchain.toml`](rust-toolchain.toml)) and **Node.js 24+** to build the embedded UI.

```bash
# 1. Build embedded UI & single Rust binary
npm --prefix ui ci && npm --prefix ui run build
cargo build --release --locked -p rrouter

# 2. (Optional) Import starter providers & routes
./target/release/rrouter import config.example.toml

# 3. Create your first client API key (raw key is shown once)
./target/release/rrouter key create --name dev --rpm 120 --max-concurrency 8

# 4. Validate config & start the server (dashboard at http://127.0.0.1:8080/ui/)
./target/release/rrouter check
RROUTER_ADMIN_USER=admin \
RROUTER_ADMIN_PASSWORD='change-me-strong-password' \
RROUTER_MASTER_KEY='change-me-master-key' \
./target/release/rrouter serve
```

> **Local / Ollama providers:** Plaintext `http://` and loopback/private IPs are blocked by default for SSRF safety. Allow them explicitly with:
> ```bash
> RROUTER_ALLOWED_BASE_URL_HOSTS=127.0.0.1,localhost
> ```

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

Health check endpoint: `GET /healthz` (also used by the built-in `rrouter healthcheck` command). Create at least one active client key before exposing the gateway publicly.

## Environment Variables

| Variable | Purpose |
| --- | --- |
| `RROUTER_BIND` | Bind address (default `127.0.0.1:8080`) |
| `RROUTER_DB_PATH` | SQLite database path (default `rrouter.db`) |
| `RROUTER_ADMIN_USER` / `RROUTER_ADMIN_PASSWORD` | Admin dashboard credentials (`--insecure-dev` for local dev without one) |
| `RROUTER_MASTER_KEY` | Enables Argon2id + AES-256-GCM encryption for stored keys & alert tokens |
| `RROUTER_ALLOWED_BASE_URL_HOSTS` | Comma-separated allowlist of hostnames, IPs, or CIDRs exempt from SSRF/HTTPS blocking |
| `RROUTER_TRUSTED_PROXIES` | Comma-separated proxy IPs/CIDRs trusted for `X-Forwarded-For` |
| `RROUTER_COOKIE_SECURE` | Force `Secure` cookie attribute behind TLS proxies |
| `RROUTER_OTLP_ENDPOINT` | Optional OTLP HTTP endpoint for trace export |

## CLI

| Command | Description |
| --- | --- |
| `rrouter serve` | Start gateway + embedded UI (`--allow-unauthenticated-local`, `--insecure-dev`) |
| `rrouter check` | Validate config, routes, and secret references |
| `rrouter healthcheck [--url ...]` | Probe `/healthz` |
| `rrouter key ...` | Create, list, revoke, and configure client API keys |
| `rrouter provider-key ...` | Manage multi-key pools (import, enable, disable, delete, test) |
| `rrouter export` / `rrouter import` | Export or import TOML configuration |
| `rrouter backup` / `rrouter restore` | Hot SQLite backup and verified restore |
| `rrouter migrate-kdf [--rollback]` | Migrate secrets between legacy SHA-256 (`enc:`) and Argon2id (`enc:v2:`) |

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

## License

Licensed under the **GNU Affero General Public License v3.0 (`AGPL-3.0-only`)** — see [`LICENSE`](LICENSE) for details.

Copyright (C) 2026–2027 [`prdhann`](https://github.com/prdhann).
