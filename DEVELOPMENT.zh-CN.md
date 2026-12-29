# Ride 开发与技术架构指南

[English](DEVELOPMENT.md) · **简体中文** · [返回 README](README.zh-CN.md)

本文档面向贡献者与模块开发者，介绍 Ride 的技术架构、源码构建流程、完整 CLI 参考以及自定义 OCI 模块（`protocol: "0.1.2"`）开发方法。

---

## 架构概览

Ride 将 **零内置引擎微内核**（`ride-kernel`）与 **可热插拔 WebAssembly（`wasm32-wasip3`）OCI 模块** 解耦，所有节点通过单一 HTTP(S) + 内嵌 **Zenoh** WebSocket 端口通信（默认端口 `17433`，支持 `--port` / `--bind` 自定义或挂在反向代理后使用标准端口）。

```mermaid
flowchart TB
    subgraph Peers["多端客户端 / Peer"]
        Desktop["Tauri 桌面端"]
        Android["Android 客户端"]
        TUI["终端 TUI"]
    end

    subgraph Bus["单端口 HTTP(S) 服务（默认 :17433）"]
        Zenoh["/zenoh · Zenoh WS 总线"]
        Blobs["/blobs · WASM CAS"]
        Mods["X-Ride-Module / 子域 · 模块 HTTP"]
    end

    subgraph Central["Central (ride-kernel · Wasmtime WASIp3 + AsyncAPI ACL)"]
        Std["ride-std (4 核心)"]
        Ext["ride-std-ext (6 扩展)"]
        Foundry["Foundry & 第三方模块"]
    end

    Desktop & Android --> Bus
    TUI --> Zenoh
    Bus --> Central
```

### 核心架构约束

- **零内置引擎微内核**：`ride-kernel` 零内嵌 WASM。官方模块（`ride-std`、`ride-std-ext`）与第三方模块完全平等，统一以确定性 OCI 1.1 制品与内容寻址存储（`<home>/blobs/sha256/`）挂载至 `<home>/modules/*/`。
- **单一事实源 + 单端口协议栈**：会话状态持久化在 `ride-std-agent` 内部的 guest 侧 SQLite 中（`ride-kernel` 零宿主 SQLite 依赖），经 `GET /zenoh` 通过 `agent/events/catchup`、`agent/events/page` 与 `agent/events/live/{agentId}` 增量同步至 Peer 副本，Peer 再经 `peer/session/stream` 向界面实时推送。`.wasm` 构件经 `GET /blobs/{sha256}` 下发；Central 经 `<storage_key>.*` 子域或 `X-Ride-Module: <storage_key>` 路由鉴权后的模块 HTTP 请求，Peer 回环网关则通过带 MAC 签名的隔离源（`http://<storage_key>-<ticket>.localhost:<port>`）向 WebView `<iframe>` 提供界面。
- **AsyncAPI 3.0 契约与能力 ACL**：每个模块必须在 `module.json` 中显式声明收发通道、传输语义（`request`、`request_stream`、`gather`、`publish`、`liveliness`、`virtual`）、位置约束（`central`、`local`、`any`）与 Payload JSON Schema。宿主机能力（`kernel/host/fs`、`kernel/host/exec`、`kernel/host/env`、`kernel/clipboard/*`）统一建模为受审批保护的虚拟通道。
- **纯声明式开源归属**：宿主与模块各自维护静态 `license.json`，打包为 OCI 层 `application/vnd.ride.license.v1+json`，由 `ride about` 与图形界面「关于」页自动聚合呈现。

传输帧格式、会话投影与通道 ACL 细则请参见 [`docs/sync-protocol.md`](docs/sync-protocol.md)。

## 官方 OCI 模块清单（`protocol: "0.1.2"`）

统一发布至 GHCR（包路径 `ghcr.io/sheason2019/<module>`，正式版对齐 `:protocol-0.1.2`，预发布版位于 `:nightly`），并由 `ghcr.io/sheason2019/ride-candidates` 索引。

### 核心套件 — `ghcr.io/sheason2019/ride-std`

| 模块包 | 职责说明 |
| --- | --- |
| `ride-std-provider` | LLM 服务商配置、模型目录与流式协议适配（`openai_chat_complete`、`openai_responses`、`anthropic_messages`） |
| `ride-std-agent` | Agent 实体、SQLite 持久化会话存储、对话轮次循环与扩展挂载点 |
| `ride-std-peer` | Peer 会话副本、按视口懒解码的 `PromptView` 视图投影、斜杠命令与会话控制 RPC |
| `ride-std-chat` | 同构聊天界面（Web iframe 与基于 `ratatui.wit` 的声明式 TUI）及共享配置协调器 |

### 扩展套件 — `ghcr.io/sheason2019/ride-std-ext`

| 模块包 | 职责说明 |
| --- | --- |
| `ride-std-ext-dispatch` | 同构跨机器工具调度（`bash`、`read`、`write`、`edit`、`grep`、`glob`、`instructions`） |
| `ride-std-ext-subagents` | 多 Agent 协同编排工具（`sub_agent`、`sub_agents`、`report`、`audit`） |
| `ride-std-ext-mcp` | Model Context Protocol（`stdio` 与 Streamable HTTP）及双向收件箱方言 |
| `ride-std-ext-foundry` | 基于内置 `ride_js_runtime.wasm` 的零工具链 JS 模块开发、校验、OCI 打包、热安装与自检工具 |
| `ride-std-ext-novel` | 动态小说书库、Agent 共创工具、后台存档代理与阅读器 MiniApp |
| `ride-std-ext-time` | 零权限时间戳切面标注模块 |

## 从源码构建

### 环境依赖

- **Rust**（`edition = 2024`，MSRV `1.100`）及 `wasm32-wasip3` 编译目标（`rustup target add wasm32-wasip3`）
- **`wasi-sdk-35+`**：解压至 `target/wasi-sdk-35` 或同时导出 `WASI_SDK` 与 `WASI_SDK_PATH` 环境变量（编译 guest WASM 模块中的 `libsqlite3-sys` 与 `rquickjs-sys` 所需）
- **Node.js 20+** 与 **pnpm 9+**（用于构建模块前端与 Tauri 壳层）

### 三段标准构建流程

```bash
# 1. 安装前端工作区依赖、编译全部 WASM 模块并打包为确定性 OCI 制品
pnpm --dir crates/ride-tauri/ui install --frozen-lockfile
cargo build --release \
  -p ride-std-agent -p ride-std-provider -p ride-std-peer -p ride-std-chat \
  -p ride-std-ext-dispatch -p ride-std-ext-subagents -p ride-std-ext-mcp \
  -p ride-std-ext-time -p ride-std-ext-novel -p ride-std-ext-foundry \
  -p ride-js-runtime \
  --target wasm32-wasip3
node scripts/package-ride-std.mjs --module all --format oci --oci-tar --tag dev

# 2. 编译原生 CLI / TUI（或按需构建桌面端 / Android）
cargo build --release -p ride-cli
# 桌面端 GUI（可选）：
# (cd crates/ride-tauri && ./ui/node_modules/.bin/tauri build)

# 3. 启动 Central 并热安装本地构建的 OCI 模块包
./target/release/ride central &
./target/release/ride module install ./dist/ride-std.oci
./target/release/ride doctor
./target/release/ride
```

日常本地迭代可直接运行 `node scripts/dev-ride-std.mjs [--url <central-url>] [--watch-wasm]` 自动增量重编并热推给运行中的 Central。

完整的 Linux / macOS / Windows（PowerShell）/ Android APK / iOS 与 `adb reverse` 真机调试指南，请查阅 **[`BUILD.md`](BUILD.md)**。

## 完整 CLI 参考

| 命令 | 说明 |
| --- | --- |
| `ride` / `ride connect --url <url>` | 启动 TUI 连接本机或远端 Central（支持 `--agent <name>` 与 `RIDE_SECRET` 鉴权） |
| `ride central` | 启动单进程 Central 节点承载一个工作区（支持 `--bind`、`--port`、`--home`，默认 `0.0.0.0:17433`、`~/.ride`） |
| `ride reload` | 热重载本机 Central 的 `<home>/config.json`（含 `remote_secret`） |
| `ride doctor` | 诊断 Central 连接、已挂载模块与 AsyncAPI 契约兼容性状态 |
| `ride about` | 查看构建版本与聚合后的开源依赖许可信息 |
| `ride module`（`list` / `info` / `install` / `upgrade`） | 列出、预览、安装或批量升级 OCI 模块（支持镜像地址、本地目录与 `.oci.tar.gz` 离线包） |
| `ride module`（`enable` / `disable` / `rollback` / `remove`） | 启停模块、离线回滚至上一可用摘要，或卸载模块（加 `--purge` 同步清理数据） |
| `ride module`（`permissions` / `grant` / `approve`） | 查看权限授予状态、配置持久化策略，或处理挂起的运行时权限请求 |
| `ride module candidate`（`subscribe` / `list` / `install` / `refresh`） | 订阅 OCI 候选模块目录、浏览并批量安装模块 |
| `ride module mirror` / `login` / `logout` / `gc` | 配置 OCI 镜像加速、管理私有仓库凭据与回收未引用的 CAS 构件 |

## 开发自定义模块

查看上游契约、校验、打包、热加载与自检模块所需的工具均已内置在 `ride` CLI 中，**无需克隆本仓库即可独立开发**（运行 `ride module --help` 可查看最新模块开发规范链接）：

```bash
# 直接拉取宿主 WIT 契约文件（无需克隆仓库）
RAW="https://github.com/sheason2019/Ride/raw/main"
mkdir -p wit/deps
curl -fsSL "$RAW/crates/ride-kernel/wit/kernel.wit" -o wit/deps/kernel.wit

# 查看上游清单、缓存外部 oci:// $ref、校验打包、热重载监听与接口探测
ride module manifest ghcr.io/sheason2019/ride-std-agent
ride module pull-deps ./my-module
ride module check ./my-module --online
ride module bundle ./my-module
ride module pack ./my-module -o my-module.oci.tar
ride module dev ./my-module
ride module probe <module-id> --http /
ride module logs <module-id>
```

三种模块开发路径：

1. **原生 Rust WASM（`wasm32-wasip3`）** — 编写一套同构组件运行于 Central/Peer，按需导出 `wasi:http/handler@0.3.0` 提供 Web UI 或接入 `ride:ratatui` 渲染 TUI 界面。参考示例：[`examples/kernel-wasm`](examples/kernel-wasm) 与 [`examples/counter-example`](examples/counter-example)。
2. **Foundry 零工具链 JavaScript 模块** — 启用 `ride-std-ext-foundry`，直接在对话中让 Agent 使用 `ride.sqlite`、`ride.fs`、`ride.http`、`ride.bus` 编写、验证、打包并热安装 JS 模块。
3. **标准 OCI 分发** — 使用 `oras` 或参考 [`examples/ghcr-publish.yml`](examples/ghcr-publish.yml) 发布至 GHCR 或任意 OCI 1.1 镜像仓库。

## 仓库结构

- [`crates/ride-kernel/`](crates/ride-kernel) — 纯微内核：Wasmtime（`wasm32-wasip3`）、Zenoh 总线、AsyncAPI 门禁与 OCI CAS
- [`crates/ride-std/`](crates/ride-std) — 纯安全核心模块（`provider`、`agent`、`peer`、`chat`）与 Web UI（`@ride/std-ui`）
- [`crates/ride-std-ext/`](crates/ride-std-ext) — 可选扩展模块（`dispatch`、`subagents`、`mcp`、`foundry`、`novel`、`time`）与 `ride-js-runtime`
- [`crates/ride-cli/`](crates/ride-cli) — `ride` 命令行入口（`central`、`connect`、`module`、`doctor`、`about`）
- [`crates/ride-ratatui/`](crates/ride-ratatui) — 原生 Ratatui TUI 宿主（通过 `ratatui.wit` 与 WASM 解耦）
- [`crates/ride-tauri/`](crates/ride-tauri) — 跨平台桌面端（macOS / Windows / Linux）与移动端（Android / iOS）壳层
- [`examples/`](examples) — 独立模块示例与 GHCR 发布工作流模板
- [`scripts/`](scripts) — CLI 一键安装脚本（`install.sh` / `install.ps1`）、确定性 OCI 打包脚本、更新清单生成器、本地热更新监听与全仓锁步版本工具
- [`docs/`](docs) — 同步协议、UI 设计规范与反劣化门禁文档

## 工程文档索引

- [`BUILD.md`](BUILD.md) — 多平台构建与模块安装验证权威指南
- [`docs/sync-protocol.md`](docs/sync-protocol.md) — 单端口 HTTP(S) + Zenoh 传输与会话同步协议
- [`docs/ui-guidelines.md`](docs/ui-guidelines.md) — 视觉令牌、玻璃层级与壳层 UI 规范
- [`docs/lint-gate.md`](docs/lint-gate.md) — 提交前质量门禁与反劣化规则说明
- [`AGENTS.md`](AGENTS.md) — 仓库维护准则与 AI Agent 协作标准流程
