<div align="center">
  <img src="crates/ride-tauri/icons/128x128@2x.png" alt="Ride Logo" width="112" height="112" />
  <h1>Ride</h1>
  <p><strong>模块化本地优先 AI 工作空间</strong></p>
  <p>
    <a href="https://github.com/sheason2019/Ride/releases"><img src="https://img.shields.io/github/v/release/sheason2019/Ride?include_prereleases&label=release" alt="Release" /></a>
    <a href="https://crates.io/crates/ride-cli"><img src="https://img.shields.io/crates/v/ride-cli?include_prereleases&label=crates.io" alt="crates.io" /></a>
    <img src="https://img.shields.io/badge/platforms-macOS%20%7C%20Windows%20%7C%20Linux%20%7C%20Android%20%7C%20TUI-blue" alt="Platforms" />
    <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-green" alt="License: MIT OR Apache-2.0" />
  </p>
  <p>
    <a href="README.md">English</a> · <strong>简体中文</strong>
  </p>
</div>

<br />

**Ride** 是一个运行在你自己电脑或服务器上的个人 AI 工作空间，支持 **macOS、Windows、Linux、Android 与终端 TUI** 多端实时同步。

与一上来就索要全部系统权限的传统 AI 客户端不同，Ride 默认从纯净、零危险权限的核心起步，并通过内置 **模块商店** 按需扩展能力——无论是跨机器文件与终端工具、多子代理协作、MCP 服务接入，还是互动小说阅读器与对话内现做现装的自定义小应用，都可以随用随装、随时启停。

## 为什么选择 Ride？

- **一个工作空间，全端无缝衔接**：把工作空间跑在自己的电脑或家用服务器上，随时在桌面端、Android 手机或终端里接续同一段对话。即便关掉客户端，Agent 依然会在后台继续完成任务。
- **按需模块化，权限透明可控**：核心对话套件 **无需任何文件系统或命令执行权限** 即可运行。每当扩展需要读写文件、运行命令或访问剪贴板时，Ride 都会明确征求你的同意（**仅本次允许 / 始终允许 / 拒绝**），并支持不重启热更新与一键回滚。
- **自带模型，数据留在本地**：支持接入 OpenAI（Chat Completions / Responses）与 Anthropic 兼容接口，随时为每个 Agent 切换模型或调整推理强度，所有会话记录全部持久化保存在你自己的设备上。
- **聊着聊着就把工具和小应用做出来**：启用 **Module Foundry** 后，只需在聊天里描述需求，Agent 就能自动编写、验证并热安装专属的 MiniApp、工作区标签页或新工具，无需在本机配置开发环境。
- **透明可控，内置在线更新**：桌面端与 Android 内置 **稳定版 / 测试版** 应用内更新；随时在 **资源监控** 中查看各设备与模块的 CPU、内存与磁盘占用，并在 **关于** 页查看全部开源协议归属。

## 快速上手

### 第一步：下载与安装

#### 桌面端与 Android 客户端

前往 **[GitHub Releases](https://github.com/sheason2019/Ride/releases)** 下载对应平台的安装包（桌面端与 Android 均支持应用内切换稳定版 / 测试版在线更新）：

| 平台 | 安装包 |
| --- | --- |
| **macOS（Apple Silicon）** | `.dmg` 桌面安装包 |
| **Windows（`x86_64`）** | `.exe` / `.msi` 桌面安装程序 |
| **Android（`arm64`）** | `.apk` 安装包（支持直接侧载安装） |
| **Linux 桌面端** | 从源码构建（参见 [`BUILD.md`](BUILD.md)） |

> [!NOTE]
> **macOS Gatekeeper 提示**：`.dmg` 采用自签名（Ad-hoc）构建，未经 Apple 公证。将 `Ride.app` 拖入 `/Applications` 后，尝试打开一次并在 **系统设置 → 隐私与安全性** 中点击 **仍要打开**（或执行一次 `xattr -cr /Applications/Ride.app`）即可正常使用。

#### CLI 与终端 TUI（`ride`）

官方为 **macOS（`arm64`）**、**Linux（`x86_64` / `arm64`）** 与 **Windows（`x86_64`）** 均提供预编译二进制，任选以下一种方式即可安装：

**方式 A — 系统原生一键脚本**（自动校验 SHA-256，无需安装 Rust）

- **macOS 与 Linux**：
  ```sh
  curl -fsSL https://raw.githubusercontent.com/sheason2019/Ride/main/scripts/install.sh | sh
  ```
- **Windows（PowerShell）**：
  ```powershell
  irm https://raw.githubusercontent.com/sheason2019/Ride/main/scripts/install.ps1 | iex
  ```
  可通过环境变量 `RIDE_CHANNEL=beta`、`RIDE_VERSION=v0.1.2-rc.2` 或 `RIDE_INSTALL_DIR` 指定版本与安装目录。

**方式 B — `cargo-binstall` 或 `cargo install`**（经由 [crates.io](https://crates.io/crates/ride-cli)）

```sh
# 推荐：通过 cargo-binstall 直接拉取预编译二进制
cargo binstall ride-cli

# 或通过 cargo 从 crates.io 编译安装
cargo install --locked ride-cli
```

> [!TIP]
> 在首个正式版发布前（当前为预发布版本如 `0.1.2-rc.2`），使用 Cargo 安装时需显式指定版本号：`cargo binstall ride-cli@0.1.2-rc.2` 或 `cargo install --locked ride-cli --version 0.1.2-rc.2`。也可直接前往 **[GitHub Releases](https://github.com/sheason2019/Ride/releases)** 手动下载 `.tar.gz` / `.zip` 压缩包。

### 第二步：安装基础套件

Ride 本体是轻量宿主，不捆绑固定引擎——首次打开时只需安装一次官方基础套件即可进入工作区：

**图形界面（桌面端 / Android）**

1. 打开 **Ride**，选择 **本机**（或添加远端 Central 地址）。
2. 进入 **模块 → 模块商店**，添加官方订阅源：`ghcr.io/sheason2019/ride-candidates`（使用预发布版本时在地址后加上 `:nightly`）。
3. 安装 **Ride Chat**（`ride-std-chat`，会自动解析安装核心依赖模块）及需要的扩展模块，确认权限审批后，点击 **进入服务器** 即可开始使用。

**终端模式（CLI / 远端服务器）**

```bash
# 1. 启动工作空间服务端（默认监听 0.0.0.0:17433，可通过 --bind / --port 自定义）
ride central

# 2. 在另一个终端中安装官方基础模块（会自动解析核心依赖）
#    （使用预发布版本时，请为 ride-std-chat 与 ride-candidates 加上 :nightly）
ride module install ghcr.io/sheason2019/ride-std-chat

# 3. 可选：订阅官方模块商店并按需安装扩展模块
ride module candidate subscribe ghcr.io/sheason2019/ride-candidates
ride module install ghcr.io/sheason2019/ride-std-ext-dispatch

# 4. 启动终端聊天界面
ride
```

### 第三步：配置模型并开始对话

1. 在工作区打开 **模块配置**（或在终端内输入 `/config`）。
2. 添加你的 OpenAI 或 Anthropic 兼容服务商（填写接口地址、API Key 与模型列表）并点击 **保存**。
3. 在输入框选择模型并发送第一条消息——Ride 会自动为你创建并命名新的 Agent。

## 官方扩展生态

在模块商店订阅 **`ghcr.io/sheason2019/ride-candidates`**，即可按需单独或整套安装官方模块：

| 扩展模块 | 提供的能力 |
| --- | --- |
| **Ride 核心模块** | 核心聊天体验、持久化多 Agent 会话、图片附件、模型切换以及 Web 与终端双端界面（`ride-std-chat`、`ride-std-peer`、`ride-std-agent`、`ride-std-provider`）。**零系统危险权限。** |
| **Local Tools** | 让 Agent 跨已连接的桌面端与服务器机器读写、检索文件并执行终端命令（`ride-std-ext-dispatch`）。 |
| **Subagents** | 多子代理协同——把并行子任务交给子代理执行，并集中查看进度与汇报结果（`ride-std-ext-subagents`）。 |
| **MCP Bridge** | 接入外部 Model Context Protocol 工具服务（支持 `stdio` 与 Streamable HTTP）及双向收件箱（`ride-std-ext-mcp`）。 |
| **Module Foundry** | 直接在对话中让 Agent 创作、测试并热安装自定义 MiniApp、顶层标签页或新的 Agent 工具（`ride-std-ext-foundry`）。 |
| **Dynamic Novel** | 与 Agent 共创互动分支小说，并在内置多存档阅读器 MiniApp 中沉浸式游玩（`ride-std-ext-novel`）。 |
| **Timestamp** | 零额外权限为 Agent 注入准确的时间感知能力（`ride-std-ext-time`）。 |

## 日常使用指南

### 多设备互联

1. 在常驻电脑或 Linux 服务器上运行 `ride central`（或保持主力机的桌面客户端在线）。可通过 `--port <port>` 与 `--bind <ip>` 自定义监听地址与端口，例如放在反向代理后时运行 `ride central --bind 127.0.0.1 --port 18080`。
2. 在 `~/.ride/config.json` 中设置 `remote_secret` 后执行 `ride reload`，为远端接入开启密钥认证。
3. 在手机、另一台电脑或终端上输入服务器地址（支持任意 `http(s)://<host>:<port>` 或反代域名如 `https://ride.example.com`；仅填写裸主机/IP 时默认使用 `17433` 端口）：
   - **桌面端 / Android**：点击 **添加 Central**，填写地址与密钥即可随时切换节点。
   - **终端 TUI**：执行 `ride connect --url https://ride.example.com`（或 `http://<host>:<port>`，也可用环境变量 `RIDE_SECRET` 传入密钥）。

### 常用聊天斜杠命令

在输入框（Web 端或 TUI 均可）输入 `/` 即可快速触发常用操作：

| 命令 | 作用 |
| --- | --- |
| `/new [name]` | 使用当前模型新建一个 Agent |
| `/models <model>` | 切换当前 Agent 使用的模型 |
| `/effort <level>` | 调整思考强度（`low` / `medium` / `high` / `xhigh` / `max` / `default`） |
| `/compact` | 压缩当前会话上下文，释放上下文窗口 |
| `/config` | 打开工作区或当前 Agent 的模块配置 |
| `/modules` | 管理已安装的模块与权限 |
| `/help` | 查看所有可用斜杠命令 |
| `/exit` | 退出终端界面（Agent 会继续在 Central 上运行） |

### 模块管理、权限控制与诊断

- **细粒度权限**：随时在 **模块** 页面查看或修改各模块的权限策略（允许 / 询问 / 拒绝），也可在弹出运行时权限请求时按需决策。
- **一键更新与回滚**：在 **模块商店** 一键升级已安装模块；如果新版本不合预期，点击 **回滚**（或运行 `ride module rollback <id>`）即可离线恢复至上一个可用版本。
- **健康检查与资源监控**：在应用内打开 **资源监控** 查看每个模块的实时 CPU、内存与磁盘占用，或在终端运行 `ride doctor` 一键检查节点状态。

## 开发者与贡献指南

如果你想从源码构建、了解 Ride 的 WASM 微内核与 Zenoh 通信架构，或开发并发布自己的 OCI 模块，请参阅技术文档：

- **[`DEVELOPMENT.zh-CN.md`](DEVELOPMENT.zh-CN.md)**（[English](DEVELOPMENT.md)）— 技术架构、源码构建流程、完整 CLI 参考与自定义模块开发指南
- **[`BUILD.md`](BUILD.md)** — Linux / macOS / Windows / Android / iOS 多平台构建权威指南
- **[`docs/sync-protocol.md`](docs/sync-protocol.md)** — 单端口 HTTP(S) + Zenoh 传输与会话同步协议
- **[`examples/`](examples)** — 独立 Rust WASM 与 MiniApp 模块开发示例

## 开源协议

Ride 采用 **[MIT](LICENSE-MIT)** 与 **[Apache-2.0](LICENSE-APACHE)** 双重许可协议，你可以任选其一使用。

在应用中打开 **关于**（或在终端运行 `ride about`）即可查看所有第三方开源组件许可归属。
