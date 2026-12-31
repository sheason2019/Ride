<div align="center">
  <img src="crates/ride-tauri/icons/128x128@2x.png" alt="Ride Logo" width="112" height="112" />
  <h1>Ride</h1>
  <p><strong>Modular local-first AI workspace</strong></p>
  <p>
    <a href="https://github.com/sheason2019/Ride/releases"><img src="https://img.shields.io/github/v/release/sheason2019/Ride?include_prereleases&label=release" alt="Release" /></a>
    <a href="https://crates.io/crates/ride-cli"><img src="https://img.shields.io/crates/v/ride-cli?include_prereleases&label=crates.io" alt="crates.io" /></a>
    <img src="https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20Android%20%7C%20TUI-blue" alt="Platforms" />
    <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green" alt="License: MIT OR Apache-2.0" />
  </p>
  <p>
    <strong>English</strong> · <a href="README.zh-CN.md">简体中文</a>
  </p>
</div>

<br />

**Ride** is a personal AI workspace that runs on your own computer or server and stays in sync across **macOS, Windows, Linux, Android, and your terminal**.

Unlike monolithic AI apps that ask for full access upfront, Ride starts with a clean, zero-permission core and lets you add capabilities on demand from its built-in **Module Store**—from cross-machine coding tools, multi-agent teamwork, and MCP integrations to interactive MiniApps and AI-built custom tools.

## Why Ride?

- **One Workspace, Every Device**: Keep your workspace running on your laptop or a home server, then pick up the exact same conversation from desktop, Android, or a terminal over SSH. Agents keep working in the background even after you close the app.
- **Modular by Design, Safe by Default**: The core chat suite needs **zero** file or terminal access. Whenever an extension wants to read files, run shell commands, or access your clipboard, Ride asks clearly (**Allow once**, **Always allow**, or **Deny**). Install, upgrade, toggle, or roll back any module without restarting.
- **Bring Your Own Models**: Connect OpenAI (Chat Completions & Responses) or Anthropic-compatible providers with your own API keys. Switch models or adjust thinking effort per Agent anytime, while keeping all conversation history stored locally on your machine.
- **Turn Ideas into MiniApps & Tools Inside Chat**: Enable **Module Foundry** and ask your Agent to build a tracker, dashboard, or helper tool—it can create, test, and install live MiniApps and custom Agent tools right inside your workspace with no coding environment required.
- **Transparent & Self-Updating**: Stay current with built-in **Stable / Beta** in-app updates on Desktop and Android, watch live CPU/memory/disk usage in **Resource Monitor**, and inspect every open-source license in **About**.

## Quick Start

### 1. Download & Install Ride

#### Desktop & Android App

Download installers from **[GitHub Releases](https://github.com/sheason2019/Ride/releases)** (both Desktop and Android support built-in Stable / Beta in-app updates):

| Platform | Installer |
| --- | --- |
| **macOS (Apple Silicon)** | `.dmg` desktop installer |
| **Windows (`x86_64`)** | `.exe` / `.msi` desktop installer |
| **Android (`arm64`)** | `.apk` package (direct sideload) |
| **Linux Desktop** | Build from source (see [`BUILD.md`](BUILD.md)) |

> [!NOTE]
> **macOS Gatekeeper**: Ad-hoc signed `.dmg` builds are not notarized by Apple. After dragging `Ride.app` to `/Applications`, try opening it once and click **Open Anyway** in **System Settings → Privacy & Security** (or clear quarantine with `xattr -cr /Applications/Ride.app`).

#### CLI & Terminal TUI (`ride`)

Prebuilt binaries are published for **macOS (`arm64`)**, **Linux (`x86_64` & `arm64`)**, and **Windows (`x86_64`)**:

**Option A — Native one-line installer** (verifies SHA-256 automatically, no Rust required)

- **macOS & Linux**:
  ```sh
  curl -fsSL https://raw.githubusercontent.com/sheason2019/Ride/main/scripts/install.sh | sh
  ```
- **Windows (PowerShell)**:
  ```powershell
  irm https://raw.githubusercontent.com/sheason2019/Ride/main/scripts/install.ps1 | iex
  ```
  Set `RIDE_CHANNEL=beta`, `RIDE_VERSION=v0.1.2-rc.2`, or `RIDE_INSTALL_DIR` to customize the release or install path.

**Option B — `cargo-binstall` or `cargo install`** (via [crates.io](https://crates.io/crates/ride-cli))

```sh
# Prebuilt binary via cargo-binstall (recommended for Rust users)
cargo binstall ride-cli

# Or build from crates.io source
cargo install --locked ride-cli
```

> [!TIP]
> While only pre-release builds are published (e.g., `0.1.2-rc.2`), pin the version with `cargo binstall ride-cli@0.1.2-rc.2` or `cargo install --locked ride-cli --version 0.1.2-rc.2`. You can also download raw `.tar.gz` / `.zip` archives directly from **[GitHub Releases](https://github.com/sheason2019/Ride/releases)**.

### 2. Install the Starter Suite

Ride ships as a lightweight host without a bundled AI engine—just install the official starter suite once on first launch:

**In Desktop or Android App**

1. Launch **Ride** and choose **This device** (or add a remote Central URL).
2. Open **Modules → Store** and subscribe to the official catalog: `ghcr.io/sheason2019/ride-candidates` (append `:nightly` when using pre-release builds).
3. Install **Ride Chat** (`ride-std-chat`, which automatically resolves its core dependencies) and any optional extensions you want, confirm any permission prompts, and click **Enter server**.

**In Terminal (CLI / Remote Server)**

```bash
# 1. Start your workspace server (default 0.0.0.0:17433; customize with --bind / --port)
ride central

# 2. In a new terminal, install the official starter module (auto-resolves core deps)
#    (on pre-release builds, append :nightly to ride-std-chat and ride-candidates)
ride module install ghcr.io/sheason2019/ride-std-chat

# 3. Optional: subscribe to the official store catalog and install extensions individually
ride module candidate subscribe ghcr.io/sheason2019/ride-candidates
ride module install ghcr.io/sheason2019/ride-std-ext-dispatch

# 4. Launch the terminal interface
ride
```

### 3. Add a Model Provider & Start Chatting

1. Open **Module settings** in the workspace (or run `/config` in the terminal UI).
2. Add an OpenAI- or Anthropic-compatible provider with your base URL, API key, and model names, then click **Save**.
3. Pick a model in the composer and send your first message—Ride automatically creates and names a new Agent for the conversation.

## Official Extensions

Subscribe to **`ghcr.io/sheason2019/ride-candidates`** in the Module Store to browse and install official modules individually or as a bundle:

| Extension | What It Adds |
| --- | --- |
| **Ride Core Modules** | Core chat experience, persistent multi-agent conversations, image attachments, model switching, and Web + TUI interfaces (`ride-std-chat`, `ride-std-peer`, `ride-std-agent`, `ride-std-provider`). **Zero system permissions required.** |
| **Local Tools** | Lets your Agent read, search, and edit files or run shell commands across your connected desktop and server machines (`ride-std-ext-dispatch`). |
| **Subagents** | Multi-agent teamwork—delegate parallel subtasks to subagents and review their progress and audit reports (`ride-std-ext-subagents`). |
| **MCP Bridge** | Connect external Model Context Protocol servers (`stdio` or Streamable HTTP) and bidirectional message inboxes (`ride-std-ext-mcp`). |
| **Module Foundry** | Ask your Agent to create, test, and hot-install custom MiniApps, workspace tabs, or new Agent tools directly inside chat (`ride-std-ext-foundry`). |
| **Dynamic Novel** | Co-create interactive branching stories with your Agent and play them in a dedicated MiniApp reader with multiple saves (`ride-std-ext-novel`). |
| **Timestamp** | Gives your Agent accurate time awareness across messages with zero extra permissions (`ride-std-ext-time`). |

## Everyday Usage Guide

### Connecting Multiple Devices

1. Run `ride central` on an always-on computer or Linux server (or keep the desktop app running on your main machine). Use `--port <port>` and `--bind <ip>` to customize the listener—for example, `ride central --bind 127.0.0.1 --port 18080` behind a reverse proxy.
2. Set a `remote_secret` in `~/.ride/config.json` and run `ride reload` to protect remote access.
3. On your phone, laptop, or terminal, connect using your Central's URL (any `http(s)://<host>:<port>` or reverse-proxied domain such as `https://ride.example.com`; bare hostnames default to port `17433`):
   - **Desktop / Android**: Click **Add Central**, enter the URL and secret, and switch servers anytime.
   - **Terminal**: Run `ride connect --url https://ride.example.com` (or `http://<host>:<port>`, optionally passing `RIDE_SECRET`).

### Helpful Chat Slash Commands

Type `/` in the chat input (Web or TUI) to run quick workspace actions:

| Command | Action |
| --- | --- |
| `/new [name]` | Start a new Agent using the current model |
| `/models <model>` | Switch the current Agent's model |
| `/effort <level>` | Adjust reasoning effort (`low`, `medium`, `high`, `xhigh`, `max`, `default`) |
| `/compact` | Compact the current conversation context |
| `/config` | Open workspace or Agent module settings |
| `/modules` | Manage installed modules and permissions |
| `/help` | List all available commands |
| `/exit` | Leave the TUI (Agents keep running on Central) |

### Managing Modules, Permissions & Diagnostics

- **Live Permissions**: Review and edit each module's allowed capabilities anytime under **Modules**, or respond to runtime approval prompts on the fly.
- **Safe Updates & Rollback**: Upgrade modules in **Module Store** with one click. If an update misbehaves, use **Rollback** (or `ride module rollback <id>`) to restore the previous working version offline.
- **Health Check & Resource Monitor**: Open **Resource Monitor** in the app to inspect CPU, memory, and disk usage per module, or run `ride doctor` in the terminal to verify everything is healthy.

## Developers & Contributors

Want to build from source, explore Ride's WASM microkernel & Zenoh architecture, or author and publish your own OCI modules?

- **[`DEVELOPMENT.md`](DEVELOPMENT.md)** ([简体中文](DEVELOPMENT.zh-CN.md)) — Technical architecture, source build quickstart, full CLI reference, and custom module authoring guide
- **[`BUILD.md`](BUILD.md)** — Authoritative multi-platform build instructions (Linux, macOS, Windows, Android, iOS)
- **[`docs/sync-protocol.md`](docs/sync-protocol.md)** — Single-port HTTP(S) + Zenoh transport and session sync protocol
- **[`examples/`](examples)** — Standalone Rust WASM and MiniApp module templates

## License

Ride is dual-licensed under **[MIT](LICENSE-MIT)** or **[Apache-2.0](LICENSE-APACHE)**, at your option.

Open **About** in the app (or run `ride about`) to view third-party open-source attributions.
