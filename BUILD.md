# 构建指南（BUILD.md）

本文是构建的唯一权威指南。读者可能是第一次在本机构建的人，也可能是被派来构建的
agent；可能在 Linux、macOS 或 Windows 上。这里每条命令都是纯 `cargo` / `flutter` /
`cp`，不依赖仓库里的任何脚本——照抄即可。

标「**实测**」的在构建机上真跑过并附耗时；标「**未实测**」的只经代码审查。

---

## 1. 三段顺序，以及为什么不能换

```
① cargo build -p ride-std --target wasm32-wasip2
        →  target/wasm32-wasip2/<profile>/ride_std.wasm   引擎本体（12 MB 组件）
        ↓   crates/ride-kernel/build.rs 把它 gzip 后编进任何链接 kernel 的产物
② cargo build -p ride-cli          →  target/<profile>/ride      TUI
   flutter build apk               →  app-*-<profile>.apk         手机端
```

顺序是硬的，因为三件事：

| # | 事实 | 后果 |
|---|---|---|
| 1 | `build.rs` **强制内嵌**：找不到 wasm 就 `panic!`，没有「运行时读磁盘」的退路 | ① 必须早于 ② |
| 2 | 但它**分辨不出陈旧**：旧 wasm 被安静嵌入，构建期零报错 | ② 之前必须确认 ① 出自**当前源码** |
| 3 | cargokit（Flutter 的 Rust 侧）编进自己的临时 `target-dir`，那里没有任何 wasm，`build.rs` 只回退到**本树** `target/` | 手机包取决于本树已建好 ① |

**为什么陈旧比缺失更可怕**：`bundle.json`（模块声明：谁 `emits`/`accepts` 哪些 WIT
接口）是 `include_str!` 编进 host 的，wasm 却是另一个独立内嵌的文件。两者一旦来自不同
时刻，host 就拿着**新的**声明去校验**旧的**组件——`wasm.rs` 的
`validate_onion_declarations` 报「`declares … but does not export it`」，或运行时路由
层报 `no module handles \`ride:std/...\``。这跟「忘了建 wasm」的 panic 完全不同：它
**不报错就构建成功**，一直到用户打开客户端才炸。

**实测到的**（Linux，见文末）：

- 缺 wasm：`build.rs:42` panic，`no ride_std.wasm to embed`，exit **101**。
- 陈旧 wasm：源码比 wasm 新时建 TUI，cargo 只重编 host（24.5s），**wasm 字节不变**，
  构建成功、0 报错。**这就是危险的形状**：构建全绿，错在运行时才现。

这个「声明与组件对不上」的运行时错误**由代码结构推得，未逐条复现**：`host.rs:674` 用
`include_str!("../../ride-std/bundle.json")` 把声明编进 host；`wasm.rs:377` 的
`onion_schema(component, …)` 从**组件**的 import 推导 schema，两者在
`wasm.rs:1210` 的 `validate_onion_declarations(manifest, &schema)` 相遇。声明新、
组件旧，就在那里对不上。

> 推论：改了 `crates/ride-std/{src,wit,Cargo.toml}` 或 `Cargo.lock` 中任何东西，就重建 ①。
> **不要**为省时间手动 `RIDE_STD_WASM=<某个旧文件>`。

---

## 2. 依赖

| 用途 | 依赖 | 检查 |
|---|---|---|
| 全部 | Rust + `wasm32-wasip2` target | `cargo --version`、`rustup target list --installed`（缺则 `rustup target add wasm32-wasip2`） |
| 全部 | Python 3（收尾自检，§4） | `python3 -V` / Windows `python --version` |
| 手机端 | Flutter + Android SDK | `flutter doctor` |
| 手机端 | JDK **17+，且必须是 JDK 不是 JRE** | `javac -version`（只有 `java` 不算） |

注意 `crates/ride-kernel` 的 `cargo check` / `clippy` 同样要求 ① 已存在——`.githooks/pre-commit`
与 `docs/lint-gate.md` 都按这个前提写。

---

## 3. 各平台命令

### 3.1 Linux（服务器，主构建机）

```bash
# ① 引擎
cargo build --release -p ride-std --target wasm32-wasip2
#   冷 40.21s / 热 0.10s → target/wasm32-wasip2/release/ride_std.wasm，12621331 B

# ② TUI
RIDE_STD_WASM=$PWD/target/wasm32-wasip2/release/ride_std.wasm \
  cargo build --release -p ride-cli
#   冷 106.17s / 热 0.15s → target/release/ride，52247800 B

# ② 手机端（RIDE_STD_WASM 先导出：要穿过 Gradle → cargokit 才能被 build.rs 看到）
export RIDE_STD_WASM=$PWD/target/wasm32-wasip2/release/ride_std.wasm
export JAVA_HOME=$HOME/jdk-21.0.13+9     # 指向 JDK，不是 JRE
export ANDROID_HOME=$HOME/android-sdk
cd crates/ride-flutter
flutter build apk --release --target-platform android-arm64,android-arm --split-per-abi
#   281s（含首次依赖下载）→ build/app/outputs/flutter-apk/app-{arm64-v8a,armeabi-v7a}-release.apk
#   （91.2 MB / 79.1 MB）
```

耗时量级：冷 wasm 40s、冷 TUI 106s、APK 281s；无改动时全部 ≤1s。

### 3.2 macOS（TUI；GUI 需 Xcode 命令行工具）

```bash
cargo build --release -p ride-std --target wasm32-wasip2
#   热 1.09s → 12629223 B
RIDE_STD_WASM=$PWD/target/wasm32-wasip2/release/ride_std.wasm \
  cargo build --release -p ride-cli
#   热 0.96s → target/release/ride，43344304 B
```

macOS 特有陷阱（**均实测**）：

| 陷阱 | 现象 | 对策 |
|---|---|---|
| 没有 `setsid` | `setsid: command not found`（exit 127） | 用 `nohup cmd &`，别照抄 Linux 后台写法 |
| BSD `touch` 不认 ISO 时间 | `touch -d "2020-01-01" f` → `out of range or illegal time specification` | 用 `touch -t 20200101` |
| `stat` 参数不同 | `stat -c %y` → `illegal option -- c` | macOS 用 `stat -f "%Sm"`（BSD 格式） |
| `sha256sum` 不能假定存在 | 本机实测 `/sbin/sha256sum` 在（系统自带），但别的 macOS 未必 | 用 `shasum -a 256`，或直接用 §4 的 Python；别写 `sha256sum` |
| `/usr/libexec/java_home` 找不到 JDK | `Unable to locate a Java Runtime`，但 `javac` 在 Homebrew 里 | 优先 `which javac`；`export JAVA_HOME=$(dirname $(dirname $(which javac)))` |

### 3.3 Windows（TUI；PowerShell）

**以下命令未实测**（本仓库无 Windows 构建机）。依据：`crates/ride-kernel/src/host.rs`
（`#[cfg(windows)]` 分支：进程、锁、路径）、`crates/ride-kernel/src/wasm.rs`、
`crates/ride-ratatui/src/paste_burst.rs`（`#[cfg(windows)]`），以及 Rust/Flutter 的
标准行为。

```powershell
# ① 引擎
cargo build --release -p ride-std --target wasm32-wasip2
#   → target\wasm32-wasip2\release\ride_std.wasm

# ② TUI（产物名是 ride.exe）
$env:RIDE_STD_WASM = "$PWD\target\wasm32-wasip2\release\ride_std.wasm"
cargo build --release -p ride-cli
#   → target\release\ride.exe

# 可选：装到 cargo 的 bin（Windows 上目标是 ride.exe）
Copy-Item target\release\ride.exe "$env:USERPROFILE\.cargo\bin\ride.exe" -Force
```

下表同样**未实测**：

| 项 | 说明 |
|---|---|
| 没有 `sh` | 仓库不含 bash 脚本，用 PowerShell；要 POSIX 环境就进 WSL，按 §3.1 走 |
| 产物名 | `ride.exe`；安装目标同样是 `%USERPROFILE%\.cargo\bin\ride.exe` |
| `link.exe not found` | 缺 MSVC 工具链：装 Visual Studio Build Tools 的「C++ 生成工具」 |
| 路径分隔符 | `RIDE_STD_WASM` 给 `\` 或 `/` 的绝对路径都能被 `build.rs` 接受 |
| 长路径 | 仓库过深时报路径超长：开注册表 `LongPathsEnabled` |
| 手机端 | `flutter doctor` 全绿后跑同样的 `flutter build apk`；`$env:JAVA_HOME="C:\Program Files\Android\Android Studio\jbr"`、`$env:ANDROID_HOME="$env:LOCALAPPDATA\Android\Sdk"` |

---

## 4. 验证产物（唯一不能跳过的一步）

`host.rs` 内嵌的是 **gzip 后的** wasm，所以产物里的组件是一个 gzip 成员：`strings`
看不出是哪天的。唯一诚实的问题是「把里面那个成员解压出来，是否与磁盘上的 wasm 逐字节
相同」。

存成 `verify_embedded.py`（**不要提交**），三平台通用：

```python
import hashlib, sys, zipfile, zlib

wasm = open(sys.argv[1], "rb").read()
like = hashlib.sha256(wasm).hexdigest()
bad = 0

def carries(blob):
    i = blob.find(b"\x1f\x8b\x08")            # gzip 魔数
    while i >= 0:
        d, out, pos = zlib.decompressobj(16 + zlib.MAX_WBITS), b"", i
        while pos < len(blob) and not d.eof:
            try:
                out += d.decompress(blob[pos:pos + (1 << 20)])
            except zlib.error:
                break
            pos += 1 << 20
        if d.eof and out == wasm:             # 逐字节，不只看长度
            return i
        i = blob.find(b"\x1f\x8b\x08", i + 1)
    return -1

def report(label, at):
    global bad
    bad += at < 0
    print(("ok   " if at >= 0 else "FAIL ") + f"{label} +0x{at:x}")

for path in sys.argv[2:]:
    if zipfile.is_zipfile(path):              # APK：逐个 ABI 校验 Rust 库
        with zipfile.ZipFile(path) as z:
            for name in sorted(n for n in z.namelist()
                               if n.endswith("/libride_flutter.so")):
                report(f"{path}!{name}", carries(z.read(name)))
    else:
        report(path, carries(open(path, "rb").read()))
print(f"want sha256 {like} ({len(wasm)} bytes)")
sys.exit(1 if bad else 0)                    # 有 FAIL 就非 0，给脚本和 agent 用
```

一次验全部产物（**实测**：Linux TUI 0.16–0.22s、两 APK 0.27s；macOS TUI 0.17s）：

```bash
python3 verify_embedded.py target/wasm32-wasip2/release/ride_std.wasm \
    target/release/ride \
    crates/ride-flutter/build/app/outputs/flutter-apk/app-arm64-v8a-release.apk \
    crates/ride-flutter/build/app/outputs/flutter-apk/app-armeabi-v7a-release.apk
```

通过时输出（第一行是 TUI，后两行是两个 APK 各自的 ABI）：

```
ok   target/release/ride +0x31a19f
ok   ...app-arm64-v8a-release.apk!lib/arm64-v8a/libride_flutter.so +0x257bdf
ok   ...app-armeabi-v7a-release.apk!lib/armeabi-v7a/libride_flutter.so +0x1d2f81
want sha256 9f11b42d5ada9ceb73d746429d02ec1040f2df57add50a99f5f639131ffccdc2 (12621331 bytes)
```

任一 `FAIL` / `+0x-1` 表示**产物里的引擎不是这把 wasm**，脚本此时 exit 1。排查顺序：

1. 对照 `want sha256` 与你以为的 wasm——验的到底是不是你要的那份？
2. 重建 ①，重验。若转绿，原来是陈旧组件（最常见）。
3. 仍红：`target/` 里可能有多棵树/多 profile 的副本（`build.rs` 候选顺序 release
   优先于 debug）。`cargo clean` 或换干净 `--target-dir` 重来。
4. APK 仍红：确认 `RIDE_STD_WASM` 真的进了 `flutter build` 的环境（它要穿过
   Gradle → cargokit），且在 `crates/ride-flutter` 下构建。

macOS 上实测同一条命令：`ok target/release/ride +0x1320295`，0.17s，exit 0（该机
wasm 与 Linux 不同，sha256 自然不同——不同机器构建出的组件不保证逐字节相同）。

---

## 5. 常见错误速查

| 症状 | 原因 | 修法 |
|---|---|---|
| `no ride_std.wasm to embed`（`build.rs:42` panic，exit 101） | ① 没建，或 `target/` 被清 | 建 ① |
| APK 构建中同样的 panic | cargokit 临时 dir 里没 wasm，本树 `target/` 也没有 | 先在**本树**建 ① |
| `declares \`ride:…\` in accepts but does not export it` / 运行时 `no module handles \`ride:std/…\`` | host 的 `bundle.json` 比内嵌 wasm 新（陈旧组件） | 重建 ① → 重建 ② → §4 复验 |
| `Toolchain installation '/usr/lib/jvm/java-21-openjdk' does not provide the required capabilities: [JAVA_COMPILER]` | `JAVA_HOME`/`javac` 指向 **JRE** | `export JAVA_HOME=<JDK 17+>`，确认 `$JAVA_HOME/bin/javac -version` |
| 两份 `kernel.wit` 不一致（kernel 测试失败 / 客户端接口对不上） | host 改了 `crates/ride-kernel/wit/kernel.wit` 未同步 guest 副本 | `cp crates/ride-kernel/wit/kernel.wit crates/ride-std/wit/deps/kernel.wit`，重建 ①② |
| `link.exe not found`（Windows） | 缺 MSVC C++ 生成工具 | 装 Visual Studio Build Tools |
| `flutter: command not found` | 没进 PATH | `export PATH=$HOME/flutter/bin:$PATH`；Windows 把 flutter `bin` 加进 `PATH`（本体是 `flutter.bat`） |

---

## 6. 给被派来构建的 agent

1. 先读 §1，接受「不能跳步」：**不要**跳过 ① 直接建 ②。
2. 按 §3 选本平台一节逐条跑，每步确认产物文件存在（`ls -l` / `Get-Item`）。
3. ② 之前若 `crates/ride-std/` 或 `Cargo.lock` 有改动，**必须**重建 ①。
4. 收尾跑 §4。**不跑等于没构建**：里面可能是上周的引擎，而构建期零报警。
5. 验证红 → 按 §4 四步排查，不要先去猜代码有 bug。
6. 汇报：平台、profile、三件产物的字节数与 sha256、验证输出原文（含 `want sha256` 那行）。

---

## 附：实测记录

构建机：Linux x86_64（16 核 / NVMe），macOS aarch64 26.6.2。表中「未实测」项见 §3.3。

| 命令 / 场景 | 平台 | 结果 |
|---|---|---|
| 建 ① | Linux | 冷 40.21s / 热 0.10s，wasm 12621331 B |
| 建 ① | macOS | 热 1.09s，wasm 12629223 B |
| 建 ② TUI（带 `RIDE_STD_WASM`） | Linux | 冷 106.17s / 热 0.15s，ride 52247800 B |
| 建 ② TUI（带 `RIDE_STD_WASM`） | macOS | 热 0.96s，ride 43344304 B |
| 建 ② TUI（不带 `RIDE_STD_WASM`，走候选顺序） | Linux | 36.46s，通过：候选顺序找到同一份 wasm（因环境变量变了而重编） |
| 建 ② APK | Linux | 281s，91.2 MB + 79.1 MB |
| §4 验证 TUI | Linux / macOS | ok，0.16–0.22s / 0.17s |
| §4 验证两 APK | Linux | ok（arm64 +0x257bdf，armv7 +0x1d2f81），0.27s |
| 反向：改 1 字节的 wasm 去比 | Linux | 正确 `FAIL`，exit 1 |
| 反向：移走 wasm 后建 TUI | Linux | `build.rs:42` panic，exit 101 |
| 反向：源码比 wasm 新时建 TUI | Linux | 构建成功、wasm 字节不变（陈旧组件被安静内嵌） |
| BSD 陷阱：`setsid` / `touch -d` / `stat -c` | macOS | 三者均按预期失败，替代命令均可用 |
| `JAVA_COMPILER` toolchain 错误 | Linux | 复现于历史构建日志（`JAVA_HOME` 指向 JRE 时） |

**未实测清单**：Windows 的全部命令与 `.exe` 安装路径、长路径行为；macOS 的 APK 构建
（该机有 Flutter 与 Android SDK，本轮未跑）；版本差异（各机 Rust/Flutter/JDK 版本不同，
耗时会变，但量级与命令不变）。
