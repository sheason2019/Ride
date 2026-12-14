# 构建指南（BUILD.md）

本文是构建的唯一权威指南。读者可能是第一次在本机构建的人，也可能是被派来构建的
agent；可能在 Linux、macOS 或 Windows 上。这里每条命令都是纯 `cargo` / `pnpm` /
`node`（以及移动端需要的 Android SDK/NDK 或 Xcode），照抄即可。

标「**实测**」的在构建机上真跑过并附耗时/字节数；标「**未实测**」的只经代码审查。

**引擎现在是 13 个模块、15 个 wasm（11 个核心/扩展 wasm + 4 个纯 Cell+Router TUI wasm），不是一个。** `crates/ride-std/bundle.json` 声明哪些模块（含派发的
server 与 client 两个独立模块，共用一个 wasm，以及附着在 `ride-std-chat` / `ride-std-workspace-ui` / `ride-std-workspace` / `ride-std-persona` 上的 `tui.wasm`）、各自哪个文件；下面所有命令都按那个声明来。

---

## 1. 三段顺序，以及为什么不能换

```
① cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \
       -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \
       -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time \
       -p ride-std-chat-tui -p ride-std-workspace-tui -p ride-std-models-tui -p ride-std-persona-tui --target wasm32-wasip2
        →  target/wasm32-wasip2/release/ride_std_*.wasm（15 个 wasm + bundle.json + ui/）
           开发/测试热安装：运行 node scripts/package-ride-std.mjs 产出 dist/ride-std.oci 与 dist/ride-std-<version>.oci.tar.gz（跑集成测试另可加 --stage-only）
        ↓   通过 OCI 热安装把 bundle 写入目标 home 的 bundles/ride-std/
② cargo build -p ride-cli          →  target/<profile>/ride      TUI / CLI
   (cd crates/ride-tauri && ./ui/node_modules/.bin/tauri build)             桌面端 GUI（dmg/AppImage/deb/msi）
   (cd crates/ride-tauri && ./ui/node_modules/.bin/tauri android build)     Android APK
```

`ride-kernel` 是**纯微内核**：没有 `build.rs`，不内嵌任何 wasm，也不知道
`ride-std`。它启动时扫描 `<home>/bundles/*/`，挂载其中 `state.json` 标记为启用且
危险权限全部批准的 bundle。所以「引擎」和第三方 bundle 完全平等，都靠磁盘分发。

这带来一条新纪律：**原生二进制不再自带引擎**。任何要跑 daemon 的 home 都必须先
把 `bundle.json` 与 15 个 wasm + `ui/` 放进 `bundles/ride-std/code/`，并写一份 `state.json`
（启用、批准 manifest 声明的权限）。`ride bundle install ride-std`（或从 GHCR 拉取
`ghcr.io/sheason2019/ride-std:protocol-0.1.0`）会替你完成 CAS 校验与安装；各壳层 0-UI 空工作区也提供外置推荐目录一键安装入口。

开发和正式环境走同一条磁盘与热安装路径：构建完 wasm 后运行 `node scripts/package-ride-std.mjs`
产出 `dist/ride-std.oci` 与 `dist/ride-std-<version>.oci.tar.gz`，通过 `ride bundle install ./dist/ride-std.oci` 或 GUI 扩展页「选择本地包…」直接热安装 `.oci.tar.gz` 到运行中的 Daemon（或提前安装到目标 home）；内核启动时只加载 home 里已安装的 bundle，没有任何环境变量旁路或 `target/` 回退。集成测试通过 `seed_bundle_from_dir` 从暂存目录（`--stage-only`）写入各自的临时测试 `home`。

**实测**（Linux，本树）：

```sh
cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \
    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \
    -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time \
    -p ride-std-chat-tui -p ride-std-workspace-tui -p ride-std-models-tui -p ride-std-persona-tui --target wasm32-wasip2
node scripts/package-ride-std.mjs --format oci --tag dev
```

---

## 2. 依赖

| 用途 | 依赖 | 检查 |
|---|---|---|
| 全部 | Rust + `wasm32-wasip2` target | `cargo --version`、`rustup target list --installed`（缺则 `rustup target add wasm32-wasip2`） |
| 全部 | Node.js 20+（打包 `ride-std`；桌面/移动端 GUI 另需 `pnpm` 9+） | `node -v`、`pnpm -v` |
| 跑库的 wasm 单元测试（§4.1，可选） | `wasmtime` 命令行，与内核用的 wasmtime 同一版本（现为 50.0.1） | `wasmtime --version`；缺则从 wasmtime 的 GitHub release 取同版本的预编译包，放进 PATH |
| Linux GUI 系统库 | WebKitGTK 4.1 & libappindicator | `pkg-config --modversion webkit2gtk-4.1` |
| Android 打包 | JDK 17+（非 JRE）、Android SDK 35、NDK `27.3.13750724` | `javac -version`、`$ANDROID_HOME/ndk/27.3.13750724` |
| iOS 打包 | macOS Xcode + `aarch64-apple-ios{,-sim}` target | `xcodebuild -version` |

`cargo check` / `clippy`（包括 `.githooks/pre-commit` 跑的那些）只编译、不运行，不需要 ① 已建；
要跑集成测试（`cargo test`）需先构建 ① 并运行 `node scripts/package-ride-std.mjs --stage-only`（如使用独立 `CARGO_TARGET_DIR`，测试会自动从 `$CARGO_TARGET_DIR/wasm32-wasip2/release` 读取）。运行端内体验则按 §4 安装 OCI bundle 到目标 home。

---

## 3. 各平台命令

### 3.1 Linux（服务器，主构建机）

```bash
# ① 十三个模块、十五个 wasm + bundle.json + ui/
cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \
    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \
    -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time \
    -p ride-std-chat-tui -p ride-std-workspace-tui -p ride-std-models-tui -p ride-std-persona-tui --target wasm32-wasip2
node scripts/package-ride-std.mjs --stage-only

# ② TUI（运行时从 home 的已安装 bundle 或远端 daemon 加载）
cargo build --release -p ride-cli
#   → target/release/ride

# ② 桌面 GUI（Tauri，自动触发 beforeBuildCommand 构建 @ride/shell）
pnpm --dir crates/ride-tauri/ui install --frozen-lockfile
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri build)
#   → target/release/bundle/{appimage,deb}/

# ② Android APK（Tauri Android）
export JAVA_HOME=$HOME/jdk-21.0.13+9     # 指向 JDK，不是 JRE
export ANDROID_HOME=$HOME/android-sdk
export NDK_HOME=$ANDROID_HOME/ndk/27.3.13750724
export ANDROID_NDK_HOME=$NDK_HOME
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri android build --apk)
#   → crates/ride-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk
```

### 3.2 macOS（TUI / Tauri Desktop / iOS / Android）

```bash
cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \
    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \
    -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time \
    -p ride-std-chat-tui -p ride-std-workspace-tui -p ride-std-models-tui -p ride-std-persona-tui --target wasm32-wasip2
node scripts/package-ride-std.mjs --stage-only
cargo build --release -p ride-cli

# Tauri 桌面端（开发热更新 / 打包；也可从仓库根目录运行 `pnpm --dir crates/ride-tauri/ui tauri dev|build`）
pnpm --dir crates/ride-tauri/ui install --frozen-lockfile
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri dev)
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri build)

# iOS（首次需生成 gen/apple Xcode 工程）与 Rust 交叉编译校验
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri ios init --skip-targets-install)
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri ios dev)
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri ios build)
cargo check -p ride-tauri --target aarch64-apple-ios-sim
cargo check -p ride-tauri --target aarch64-apple-ios

# Android（macOS 本机 JDK 与 NDK 示例）
export JAVA_HOME=$(dirname $(dirname $(readlink -f $(which javac))))
export ANDROID_HOME="$HOME/Library/Android/sdk"
export NDK_HOME="$ANDROID_HOME/ndk/27.3.13750724"
export ANDROID_NDK_HOME="$NDK_HOME"
(cd crates/ride-tauri && ./ui/node_modules/.bin/tauri android build --apk)
```

macOS 特有陷阱（**均实测**）：

| 陷阱 | 现象 | 对策 |
|---|---|---|
| 没有 `setsid` | `setsid: command not found`（exit 127） | 用 `nohup cmd &`，别照抄 Linux 后台写法 |
| BSD `touch` 不认 ISO 时间 | `touch -d "2020-01-01" f` → `out of range or illegal time specification` | 用 `touch -t 20200101` |
| `stat` 参数不同 | `stat -c %y` → `illegal option -- c` | macOS 用 `stat -f "%Sm"`（BSD 格式） |
| `sha256sum` 不能假定存在 | 别的 macOS 未必有 | 用 `shasum -a 256`，或直接用 `node`；别写 `sha256sum` |
| `/usr/libexec/java_home` 找不到 JDK | `Unable to locate a Java Runtime`，但 `javac` 在 Homebrew 里 | 优先 `which javac`；`export JAVA_HOME=$(dirname $(dirname $(which javac)))` |

### Android 真机调试（adb reverse）

真机调试时 dev 栈跑在开发机上、经 adb 把页面推到设备，设备内的回环地址连不到
开发机。先把设备 `127.0.0.1` 的端口映射到开发机，再跑既有的 `tauri android dev`
（本仓库没有额外的启动脚本，流程不变）：

```sh
adb reverse tcp:1420 tcp:1420    # @ride/shell 的 Vite dev server（tauri.conf.json devUrl / vite.config.ts port）
adb reverse tcp:17433 tcp:17433  # daemon/API 默认端口（ride-kernel DEFAULT_PORT；改过端口则换成实际值）
adb reverse --list               # 完整性检查：以上两行都在才继续
```

`--host` 局域网模式的 HMR websocket 端口是 1421（见 shell 的 `vite.config.ts`），
回环模式下页面与 HMR 同走 1420，不需要单独映射 1421。

注意边界：这套映射只适用于「开发机跑 dev、设备经 adb 回环连过来」的调试形态，
**不适用于 Android 真机 APK 的进程内环境**。真机 APK 是设备进程里的宿主，
开发机 shell 里 `export` 的环境变量不会传进设备进程，开发机 `$PWD` 下的目录在
设备上也不存在。真机上要用的 bundle 一律走 daemon 的正常安装与同步链路（桌面或远端 daemon 在线热安装 OCI bundle 后经 CAS/blob 同步到设备）。

### 3.3 Windows（TUI / Tauri Desktop；PowerShell）

**以下命令未实测**（本仓库无 Windows 构建机）。依据：`crates/ride-kernel/src/host.rs`
（`#[cfg(windows)]` 分支：进程、锁、路径）、`crates/ride-kernel/src/wasm.rs`、
`crates/ride-tui/src/terminal/paste_burst.rs`（`#[cfg(windows)]`），以及 Rust/Tauri 的
标准行为。

```powershell
# ① 十三个模块、十五个 wasm + bundle.json + ui/
cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider `
    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist `
    -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time `
    -p ride-std-chat-tui -p ride-std-workspace-tui -p ride-std-models-tui -p ride-std-persona-tui --target wasm32-wasip2
node scripts/package-ride-std.mjs --stage-only

# ② TUI（产物名是 ride.exe）
cargo build --release -p ride-cli
#   → target\release\ride.exe

# ② Tauri 桌面端（自动触发 beforeBuildCommand 构建 @ride/shell）
pnpm --dir crates/ride-tauri/ui install --frozen-lockfile
Push-Location crates/ride-tauri; node .\ui\node_modules\@tauri-apps\cli\tauri.js build; Pop-Location

# 可选：装到 cargo 的 bin
Copy-Item target\release\ride.exe "$env:USERPROFILE\.cargo\bin\ride.exe" -Force
```

下表同样**未实测**：

| 项 | 说明 |
|---|---|
| 没有 `sh` | 仓库不含 bash 脚本，用 PowerShell；要 POSIX 环境就进 WSL，按 §3.1 走 |
| 产物名 | `ride.exe`；安装目标同样是 `%USERPROFILE%\.cargo\bin\ride.exe` |
| `link.exe not found` | 缺 MSVC 工具链：装 Visual Studio Build Tools 的「C++ 生成工具」 |
| 注册表与权限 | 若 `bundles/` 下旧版测试数据损坏，Daemon 会自动隔离错误以便升级或卸载 |
| 长路径 | 仓库过深时报路径超长：开注册表 `LongPathsEnabled` |
| Android 打包 | `$env:JAVA_HOME="C:\Program Files\Android\Android Studio\jbr"`、`$env:ANDROID_HOME="$env:LOCALAPPDATA\Android\Sdk"`，在 `crates\ride-tauri` 下运行 `node .\ui\node_modules\@tauri-apps\cli\tauri.js android build --apk` |

---

## 3.4 各 native shell 的 bundle 分发

`ride-kernel` 不内嵌引擎，原生二进制（CLI / TUI / Tauri）与 `ride-std` 引擎通过 GHCR 独立发版：

- **终端用户云原生安装（CLI / TUI / Tauri）**：
  - CLI：`ride bundle install ride-std`（通过外置推荐目录解析为 `ghcr.io/sheason2019/ride-std:protocol-0.1.0`，先执行 `InspectRemote` 预览再拉取 CAS 层）或安装离线 `.oci.tar` / `.oci` 目录；支持 `ride bundle mirror set <registry> <mirror>`、离线 `ride bundle rollback ride-std` 与 `ride bundle gc`。
  - TUI / Tauri 0-UI 空工作区：从外置可覆写推荐目录（`config/bundle-catalog.default.json`，可用 `<home>/config.json` 覆写）直接一键安装 -> 权限审批 -> 热替换秒进工作区。
- **本地构建与 OCI 热安装**：运行
  `node scripts/package-ride-std.mjs --format oci --verify-determinism` 产出
  `dist/ride-std.oci` 与可直接通过 GUI「选择本地包…」导入的 `dist/ride-std-<version>.oci.tar.gz`，随后通过 `ride bundle install` 或 GUI 扩展页直接热安装到运行中的 Daemon；跑 Rust 集成测试前另执行 `--stage-only` 写入 `target/wasm32-wasip2/release`。
- **类 `tauri dev` 自动热监听（推荐本地迭代）**：
  - 第三方/通用 bundle：`ride bundle dev ./my-bundle [--url <daemon-url>]`（监听变化并自动热安装给指定 Daemon）。
  - `ride-std` 仓库内开发：`node scripts/dev-ride-std.mjs [--url <daemon-url>] [--watch-wasm]`（按改动的子模块增量重编 UI/wasm，刷新 `.oci` 后直接推给运行中的 Daemon，内核自动跳过未变更模块）。

## 4. 验证 bundle 安装（唯一不能跳过的一步）

内核不内嵌 wasm，所以唯一诚实的问题是「目标 home 的 `bundles/ride-std/code/` 里，
`bundle.json` 声明的每一个 wasm 都在，且与刚构建的那份逐字节相同」。

```sh
root=$(git rev-parse --show-toplevel)
home=<目标 home>
# 构建 15 个 wasm 并打包确定性 OCI Layout，再通过 ride bundle install 安装到目标 home：
node scripts/package-ride-std.mjs --format oci --verify-determinism --tag 0.1.0
ride bundle install ./dist/ride-std.oci --home "$home" \
    --approve ride-std-instructions:host_fs,host_env \
    --approve ride-std-workspace:host_fs,host_env \
    --approve ride-std-provider:host_net \
    --approve ride-std-dispatch-server:host_fs,host_exec,host_env \
    --approve ride-std-dispatch-client:host_fs,host_exec,host_env \
    --approve ride-std-sources:host_exec
```

验证：`ride doctor --url <url> --home <home>` 的 `mounted` 列出模块、`bundles` 列出
已安装 bundle，`checks` 全绿即安装成功。所有发布与本地开发均通过 OCI CAS + `state.json` 安装加载。

### 4.1 端到端测试（`crates/ride-client/tests` 与 `crates/ride-tui/tests`）

所有 `ride-std-*` 组件 crate 都导入 `ride:kernel/*`，脱离内核直接用
`wasmtime run` 跑测试会因为宿主接口未提供而链接失败。它们的代码要在 wasm 里执行，
走 `crates/ride-client/tests` 与 `crates/ride-tui/tests` 下的端到端测试，由内核当宿主。

`instructions`、`persona`、`sources`、子 agent 的四个工具、以及 `bash` 与文件工具（`ride-std-dispatch`
的 server 与 client 两个模块，连 `machines` 列表）全部属于 `ride-std` bundle 自己，都在第 ① 步的 15 个 wasm 里：

`--target` 必须写出来：这条配置只对 `wasm32-wasip2` 生效，不带 `--target` 的 `cargo test`
照旧在宿主机上跑。

## 5. 常见错误速查

| 症状 | 原因 | 修法 |
|---|---|---|
| `no module handles \`ride:std-client/session@0.1.0\``（启动 TUI 或跑测试时） | 目标 home 里没有安装 `ride-std`；或未执行 `--stage-only` | 按 §4 安装 `dist/ride-std.oci` 到 home（测试则先跑 `node scripts/package-ride-std.mjs --stage-only`） |
| 跑 `crates/ride-client/tests` / `crates/ride-tui/tests` 时 `missing staged ...` / `No such file or directory` | `target/wasm32-wasip2/release` 里缺声明的 wasm 或 `bundle.json` | 按 §1 把全部 15 个 wasm 编进 `target/wasm32-wasip2/release` 并运行 `node scripts/package-ride-std.mjs --stage-only` |
| `declares \`ride:…\` in accepts but does not export it` / `no module handles \`ride:std/…\`` | 磁盘 `bundle.json` 与 wasm 来自不同构建 | 按 §4 重装同一批 |
| `Toolchain installation '/usr/lib/jvm/java-21-openjdk' does not provide the required capabilities: [JAVA_COMPILER]` | `JAVA_HOME`/`javac` 指向 **JRE** | `export JAVA_HOME=<JDK 17+>`，确认 `$JAVA_HOME/bin/javac -version` |
| `link.exe not found`（Windows） | 缺 MSVC C++ 生成工具 | 装 Visual Studio Build Tools |
| `could not execute process …`，下一条是 `No such file or directory (os error 2)` | 跑 §4.1 时 PATH 上没有 `wasmtime` | 按 §2 装 wasmtime 命令行，确认 `wasmtime --version` 有输出 |

---

## 6. 给被派来构建的 agent

1. 先读 §1，接受「不能跳步」：**不要**跳过 ① 直接建 ②。
2. 按 §3 选本平台一节逐条跑，每步确认产物文件存在（`ls -l` / `Get-Item`）。
3. ② 之前若 `crates/ride-std*/`、`crates/ride-std/bundle.json` 或 `Cargo.lock` 有
   改动，**必须**重建 ① 的全部 wasm 模块。
4. 打包 OCI bundle（`node scripts/package-ride-std.mjs --format oci`）用于热安装，并按需加 `--stage-only` 供集成测试读取。
5. 收尾跑 §4。**不跑等于没构建**：里面可能是上周的引擎，而构建期零报警。
6. 验证红 → 按 §4 四步排查，不要先去猜代码有 bug。
7. 汇报：平台、profile、各个 wasm 的字节数与 sha256、②的产物字节数、验证输出。

---

## 7. 引擎 7 个 wasm 的体积

**实测**（provider、client、workspace 行为 Linux x86_64，agent 与 instructions 行为 macOS arm64，
dispatch 行为 Windows x86_64；release，`wasm32-wasip2`）：

| 模块 | wasm 字节 | gzip -9 字节 |
|---|---|---|
| `ride_std_provider.wasm` | 1 392 298 | 347 825 |
| `ride_std_dispatch.wasm` | 3 974 619 | 1 071 315 |
| `ride_std_client.wasm` | 6 868 188 | 1 896 359 |
| `ride_std_workspace.wasm` | 10 985 571 | 3 020 045 |
| `ride_std_agent.wasm` | 805 386 | 226 710 |
| `ride_std_instructions.wasm` | 736 588 | 220 506 |
| `ride_std_persist.wasm` | 未实测 | 未实测 |
| **合计** | 未重测 | 未重测 |

`bundle.json` 的九个模块与 7 个 wasm 一一对应（dispatch 与 persist 的 server / client 各自是两个模块、共用一个 wasm）。

**拆分前**：单体 `ride_std.wasm` 12 621 331 B（12.04 MiB），gzip ≈ 3.0 MiB
（3 738 125 B，在 `253f34e` 的产物上实测）。

所以**拆分后总量变大**：上次实测的 19.04 MiB vs 12.04 MiB（**1.58×**），gzip 后
5.28 MiB vs 3.57 MiB（**+1.71 MiB**）；`ride-std-persist` 抽出后多一个 wasm，总量只增不减。原因是每个模块各自链接一份共享词汇（`serde`、`loro`、
`ride-std-core` 的 DTO、`wit-bindgen` 的胶水），wasm 链接器没有跨模块去重。
这是**用体积换隔离**：一个模块可以独立重建、独立替换、崩溃不带走别人，
这些 wasm 由磁盘分发，不进入原生产物体积。
若要压回去，唯一诚实的办法是把共享词汇抽成「以另一个组件导入」的形态，
那是下一次拆分的事，不在本次范围内。

---

## 附：实测记录

构建机：Linux x86_64（16 核 / NVMe），macOS aarch64 26.6.2。表中「未实测」项见 §3.3。

| 命令 / 场景 | 平台 | 结果 |
|---|---|---|
| 建 ①（七个 `-p`） | Linux | 全编一次 ~40s；增量 **11.57s**（原先五个），七个文件字节数见 §7 |
| 建 ② TUI | Linux | 通过 |
| 建 ② APK | Linux | 通过（历史记录：281s，91.2 MB + 79.1 MB） |
| 反向：改 1 字节的 wasm 去比 | Linux | 正确 `FAIL`，exit 1 |
| BSD 陷阱：`setsid` / `touch -d` / `stat -c` | macOS | 三者均按预期失败，替代命令均可用 |
| `JAVA_COMPILER` toolchain 错误 | Linux | 复现于历史构建日志（`JAVA_HOME` 指向 JRE 时） |

**未实测清单**：Windows 的全部命令与 `.exe` 安装路径、长路径行为；
版本差异（各机 Rust/Node/JDK 版本不同，耗时会变，但量级与命令不变）。
