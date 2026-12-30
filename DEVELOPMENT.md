# Ride Development & Architecture Guide

**English** · [简体中文](DEVELOPMENT.zh-CN.md) · [Back to README](README.md)

This document covers Ride's technical architecture, building from source, the complete `ride` CLI reference, and authoring custom OCI modules (`protocol: "0.1.2"`).

---

## Architecture Overview

Ride separates a **zero-embedded-engine microkernel** (`ride-kernel`) from **hot-swappable WebAssembly (`wasm32-wasip3`) OCI modules** communicating over a single HTTP(S) + embedded **Zenoh** WebSocket port (defaults to `17433`, configurable via `--port` / `--bind` or fronted by any reverse proxy).

```mermaid
flowchart TB
    subgraph Peers["Clients / Peers"]
        Desktop["Tauri Desktop"]
        Android["Android App"]
        TUI["Terminal TUI"]
    end

    subgraph Bus["Single HTTP(S) Port (default :17433)"]
        Zenoh["/zenoh · Zenoh WS Bus"]
        Blobs["/blobs · WASM CAS"]
        Mods["X-Ride-Module / Subdomain · Module HTTP"]
    end

    subgraph Central["Central (ride-kernel · Wasmtime WASIp3 + AsyncAPI ACL)"]
        Std["ride-std (4 Core)"]
        Ext["ride-std-ext (6 Ext)"]
        Foundry["Foundry & 3rd-Party"]
    end

    Desktop & Android --> Bus
    TUI --> Zenoh
    Bus --> Central
```

### Core Engineering Principles

- **Zero-Embedded-Engine Microkernel**: `ride-kernel` compiles with zero bundled WASM. Official modules (`ride-std`, `ride-std-ext`) and third-party plugins are equally loaded from `<home>/modules/*/` via deterministic OCI 1.1 artifacts and content-addressed blobs (`<home>/blobs/sha256/`).
- **Single Truth, Single Port**: Every conversation lives in a durable guest-side SQLite database inside `ride-std-agent` (zero host SQLite in `ride-kernel`) and syncs incrementally to Peer replicas over `GET /zenoh` (`agent/events/catchup`, `agent/events/page`, and `agent/events/live/{agentId}`), while Peers stream UI updates over `peer/session/stream`. Module `.wasm` blobs are fetched via `GET /blobs/{sha256}`; Central routes authenticated module HTTP via `<storage_key>.*` subdomains or `X-Ride-Module: <storage_key>`, while Peer's loopback gateway serves WebView `<iframe>`s on MAC-signed origins (`http://<storage_key>-<ticket>.localhost:<port>`).
- **Contract-First AsyncAPI 3.0 & Capability ACLs**: Every module declares its inbound/outbound channels, delivery semantics (`request`, `request_stream`, `gather`, `publish`, `liveliness`, `virtual`), locality (`central`, `local`, `any`), and payload JSON Schemas in `module.json`. Host capabilities (`kernel/host/fs`, `kernel/host/exec`, `kernel/host/env`, `kernel/clipboard/*`) are modeled as virtual approval-gated channels.
- **Declarative Open-Source Attribution**: Host binaries and module packages declare third-party dependencies in static `license.json` manifests packed into OCI layer `application/vnd.ride.license.v1+json` and aggregated automatically by `ride about` and the GUI About view.

For transport framing, session projection, and ACL rules, see [`docs/sync-protocol.md`](docs/sync-protocol.md).

## Official OCI Packages (`protocol: "0.1.2"`)

Published to GHCR under `ghcr.io/sheason2019/<module>` (tag `:protocol-0.1.2` for stable releases, `:nightly` for prereleases) and indexed by `ghcr.io/sheason2019/ride-candidates`.

### Core Suite — `ghcr.io/sheason2019/ride-std`

| Package | Role |
| --- | --- |
| `ride-std-provider` | LLM provider configuration, model catalog, and streaming wire protocols (`openai_chat_complete`, `openai_responses`, `anthropic_messages`) |
| `ride-std-agent` | Agent entities, durable SQLite conversation storage, turn loop, and extension hooks |
| `ride-std-peer` | Peer session replica, viewport-lazy `PromptView` projection, slash commands, and session RPC |
| `ride-std-chat` | Isomorphic Chat UI (Web iframe & declarative Ratatui TUI via `ratatui.wit`) and shared config coordinator |

### Extensions Suite — `ghcr.io/sheason2019/ride-std-ext`

| Package | Role |
| --- | --- |
| `ride-std-ext-dispatch` | Isomorphic cross-machine tools (`bash`, `read`, `write`, `edit`, `grep`, `glob`, `instructions`) |
| `ride-std-ext-subagents` | Multi-agent orchestration (`sub_agent`, `sub_agents`, `report`, `audit`) |
| `ride-std-ext-mcp` | Model Context Protocol (`stdio` & Streamable HTTP) and bidirectional inbox dialect |
| `ride-std-ext-foundry` | Zero-toolchain JS module authoring, validation, OCI packing, hot-install, and self-probing via `ride_js_runtime.wasm` |
| `ride-std-ext-novel` | Dynamic novel library, Agent co-creation tools, hidden save agents, and reader MiniApp |
| `ride-std-ext-time` | Zero-permission timestamp annotation aspect |

## Building from Source

### Prerequisites

- **Rust** (`edition = 2024`, MSRV `1.100`) with `wasm32-wasip3` target (`rustup target add wasm32-wasip3`)
- **`wasi-sdk-35+`** unpacked to `target/wasi-sdk-35` or exported via both `WASI_SDK` and `WASI_SDK_PATH` (required to compile `libsqlite3-sys` and `rquickjs-sys` for guest WASM modules)
- **Node.js 20+** and **pnpm 9+** (for module UI & Tauri shell)

### 3-Step Build Order

```bash
# 1. Install UI workspace dependencies, build all WASM modules, and package OCI artifacts
pnpm --dir crates/ride-tauri/ui install --frozen-lockfile
cargo build --release \
  -p ride-std-agent -p ride-std-provider -p ride-std-peer -p ride-std-chat \
  -p ride-std-ext-dispatch -p ride-std-ext-subagents -p ride-std-ext-mcp \
  -p ride-std-ext-time -p ride-std-ext-novel -p ride-std-ext-foundry \
  -p ride-js-runtime \
  --target wasm32-wasip3
node scripts/package-ride-std.mjs --module all --format oci --oci-tar --tag dev

# 2. Build the native CLI / TUI (or Desktop / Android app)
cargo build --release -p ride-cli
# Desktop GUI (optional):
# (cd crates/ride-tauri && ./ui/node_modules/.bin/tauri build)

# 3. Start Central and hot-install locally built OCI modules
./target/release/ride central &
./target/release/ride module install ./dist/ride-std.oci
./target/release/ride doctor
./target/release/ride
```

For iterative local development against a running Central, use `node scripts/dev-ride-std.mjs [--url <central-url>] [--watch-wasm]`.

See **[`BUILD.md`](BUILD.md)** for full platform instructions (Linux, macOS, Windows PowerShell, Android APK, iOS Xcode, and `adb reverse` debugging).

## Complete CLI Reference

| Command | Description |
| --- | --- |
| `ride` / `ride connect --url <url>` | Connect the TUI to the local Central or a remote Central (`--agent <name>`, `RIDE_SECRET` auth) |
| `ride central` | Run a Central node hosting one workspace (`--bind`, `--port`, `--home`; default `0.0.0.0:17433`, `~/.ride`) |
| `ride reload` | Reload `<home>/config.json` (including `remote_secret`) on the running Central |
| `ride doctor` | Verify Central connectivity, mounted modules, and AsyncAPI schema compatibility |
| `ride about` | Show build metadata and aggregated open-source dependency licenses |
| `ride module` (`list` / `info` / `install` / `upgrade`) | List, inspect, install, or upgrade OCI modules from registries, `.oci` dirs, or `.oci.tar.gz` archives |
| `ride module` (`enable` / `disable` / `rollback` / `remove`) | Toggle modules, roll back to the previous working digest offline, or uninstall (`--purge` deletes data) |
| `ride module` (`permissions` / `grant` / `approve`) | Inspect grants and resolve pending runtime permission approvals |
| `ride module candidate` (`subscribe` / `list` / `install` / `refresh`) | Manage OCI candidate module catalogs and batch-install packages |
| `ride module mirror` / `login` / `logout` / `gc` | Configure OCI registry mirrors, saved credentials, and garbage-collect unreferenced CAS blobs |

## Authoring Custom Modules

Everything needed to inspect upstream contracts, validate, bundle, pack, hot-reload, and probe Ride modules is built into the `ride` CLI—**no checkout of this repository is required** (run `ride module --help` for the link to the live authoring guide):

```bash
# Fetch verbatim host WIT contracts (no repo clone required)
RAW="https://github.com/sheason2019/Ride/raw/main"
mkdir -p wit/deps
curl -fsSL "$RAW/crates/ride-kernel/wit/kernel.wit" -o wit/deps/kernel.wit

# Inspect upstream manifests, cache oci:// AsyncAPI $refs, validate, pack, hot-reload, and probe
ride module manifest ghcr.io/sheason2019/ride-std-agent
ride module pull-deps ./my-module
ride module check ./my-module --online
ride module bundle ./my-module
ride module pack ./my-module -o my-module.oci.tar
ride module dev ./my-module
ride module probe <module-id> --http /
ride module logs <module-id>
```

Three ways to build modules:

1. **Native Rust WASM (`wasm32-wasip3`)** — Isomorphic Central/Peer components with optional `wasi:http/handler@0.3.0` Web UI or `ride:ratatui` TUI views. Start from [`examples/kernel-wasm`](examples/kernel-wasm) or [`examples/counter-example`](examples/counter-example).
2. **Zero-Toolchain JavaScript via Foundry** — Enable `ride-std-ext-foundry` and let an Agent write, validate, pack, and hot-install JS modules (`ride.sqlite`, `ride.fs`, `ride.http`, `ride.bus`) inside chat.
3. **OCI Distribution** — Publish to GHCR or any OCI 1.1 registry using `oras` or the workflow template in [`examples/ghcr-publish.yml`](examples/ghcr-publish.yml).

## Repository Layout

- [`crates/ride-kernel/`](crates/ride-kernel) — Pure microkernel: Wasmtime (`wasm32-wasip3`), Zenoh bus, AsyncAPI gate, and OCI CAS
- [`crates/ride-std/`](crates/ride-std) — Pure-safe core modules (`provider`, `agent`, `peer`, `chat`) and Web UI (`@ride/std-ui`)
- [`crates/ride-std-ext/`](crates/ride-std-ext) — Optional extensions (`dispatch`, `subagents`, `mcp`, `foundry`, `novel`, `time`) and `ride-js-runtime`
- [`crates/ride-cli/`](crates/ride-cli) — `ride` CLI entry point (`central`, `connect`, `module`, `doctor`, `about`)
- [`crates/ride-ratatui/`](crates/ride-ratatui) — Native Ratatui TUI host (decoupled from WASM guests via `ratatui.wit`)
- [`crates/ride-tauri/`](crates/ride-tauri) — Cross-platform Desktop (macOS / Windows / Linux) and Mobile (Android / iOS) shell
- [`examples/`](examples) — Standalone module examples and GHCR publish workflow template
- [`scripts/`](scripts) — CLI installers (`install.sh` / `install.ps1`), deterministic OCI packager, updater manifest generator, live dev watcher, and lockstep version manager
- [`docs/`](docs) — Architecture, sync protocol, UI guidelines, and lint gate docs

## Engineering Documentation

- [`BUILD.md`](BUILD.md) — Authoritative multi-platform build and module verification guide
- [`docs/sync-protocol.md`](docs/sync-protocol.md) — Single-port HTTP(S) + Zenoh transport and sync protocol
- [`docs/ui-guidelines.md`](docs/ui-guidelines.md) — Design tokens, glass surface hierarchy, and shell UI conventions
- [`docs/lint-gate.md`](docs/lint-gate.md) — Pre-commit quality gates and anti-degradation rules
- [`AGENTS.md`](AGENTS.md) — Maintainer and AI agent engineering workflow
