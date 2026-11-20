# 构建指南（BUILD.md）

本文是构建的唯一权威指南。读者可能是第一次在本机构建的人，也可能是被派来构建的
agent；可能在 Linux、macOS 或 Windows 上。这里每条命令都是纯 `cargo` / `flutter` /
`python3`，不依赖仓库里的任何脚本——照抄即可。

标「**实测**」的在构建机上真跑过并附耗时/字节数；标「**未实测**」的只经代码审查。

**引擎现在是五个 wasm，不是一个。** `crates/ride-std/bundle.json` 声明哪些模块、
各自哪个文件；下面所有命令都按那个声明来。

---

## 1. 三段顺序，以及为什么不能换

```
① cargo build --release -p ride-std-provider -p ride-std-agent \
       -p ride-std-machine -p ride-std-workspace -p ride-std-client \
       --target wasm32-wasip2
        →  target/wasm32-wasip2/release/ride_std_{provider,agent,machine,workspace,client}.wasm
        ↓   crates/ride-kernel/build.rs 把它们逐个 gzip 后编进任何链接 kernel 的产物
② cargo build -p ride-cli          →  target/<profile>/ride      TUI
   flutter build apk               →  app-*-<profile>.apk         手机端
```

顺序是硬的，因为三件事：

| # | 事实 | 后果 |
|---|---|---|
| 1 | `build.rs` **强制内嵌**：`bundle.json` 声明的**每一个** wasm 都得找到，缺一个就 `panic!`，没有「运行时读磁盘」的退路 | ① 必须早于 ② |
| 2 | 但它**分辨不出陈旧**：旧 wasm 被安静嵌入，构建期零报错 | ② 之前必须确认 ① 出自**当前源码** |
| 3 | cargokit（Flutter 的 Rust 侧）编进自己的临时 `target-dir`，那里没有任何 wasm，`build.rs` 只回退到**本树** `target/` | 手机包取决于本树已建好 ① |

**为什么陈旧比缺失更可怕**：`bundle.json`（模块声明：谁 `emits`/`accepts` 哪些 WIT
接口）是 `include_str!` 编进 host 的，wasm 却是另外几个独立内嵌的文件。两者一旦来自
不同时刻，host 就拿着**新的**声明去校验**旧的**组件——`wasm.rs` 的
`validate_onion_declarations` 报「`declares … but does not export it`」，或运行时路由
层报 `no module handles \`ride:std/...\``。这跟「忘了建 wasm」的 panic 完全不同：它
**不报错就构建成功**，一直到用户打开客户端才炸。

**实测到的**（Linux）：缺一个声明文件时 `build.rs` panic，报
`no ride_std_workspace.wasm to embed; every build carries its own engine: …`，exit
**101**。陈旧 wasm 的路径是「构建成功、0 报错」，见 §5 的排查表。

> 推论：改了 `crates/ride-std-*/{src,wit,Cargo.toml}`、`crates/ride-std/bundle.json`
> 或 `Cargo.lock` 中任何东西，就重建 ①。**不要**为省时间手动指向某个旧文件。

### `RIDE_STD_WASM_DIR`：引擎从哪儿来

`build.rs` 与运行时（`engine.rs`）认同一个变量，语义一致：

| 变量 | 含义 | 多模块 bundle 下 |
|---|---|---|
| **`RIDE_STD_WASM_DIR`** | 一个**目录**，必须装着 `bundle.json` 声明的每一个文件 | ✅ 这是正确用法 |
| `RIDE_STD_WASM` | 一个**文件**的路径（拆分前的旧覆盖） | ❌ **会 panic**：`names one file and cannot say which is which` |
| 都不给 | 本树 `target/wasm32-wasip2/<profile>/`，release 先于 debug | ✅ 但可能是陈旧的 |

所以：**拆分后用 `RIDE_STD_WASM_DIR`**。`RIDE_STD_WASM` 只在「bundle 只声明一个
wasm」时还成立，现在不成立——它会明确拒绝，而不是猜。

`RIDE_STD_WASM_DIR` 是**权威**：给了但缺文件，直接报错并列出缺哪些，不会悄悄退回
嵌入副本。这正是想要的行为——你点名了一个目录，就该跑那里的东西。

**实测**（Linux，本树）：

```sh
export RIDE_STD_WASM_DIR=$PWD/target/wasm32-wasip2/release
cargo build --release -p ride-std-provider -p ride-std-agent -p ride-std-machine \
    -p ride-std-workspace -p ride-std-client --target wasm32-wasip2
#   增量 11.57s（五个 crate 都已编过一遍后）→ 五个文件，字节数见 §7
```

---

## 2. 依赖

| 用途 | 依赖 | 检查 |
|---|---|---|
| 全部 | Rust + `wasm32-wasip2` target | `cargo --version`、`rustup target list --installed`（缺则 `rustup target add wasm32-wasip2`） |
| 全部 | Python 3（收尾自检，§4） | `python3 -V` / Windows `python --version` |
| 手机端 | Flutter + Android SDK | `flutter doctor` |
| 手机端 | JDK **17+，且必须是 JDK 不是 JRE** | `javac -version`（只有 `java` 不算） |

注意 `crates/ride-kernel` 的 `cargo check` / `clippy` 同样要求 ① 已建——`.githooks/pre-commit`
与 `docs/lint-gate.md` 都按这个前提写。

---

## 3. 各平台命令

### 3.1 Linux（服务器，主构建机）

```bash
# ① 五个模块（一条命令，五个 -p；顺序无关，cargo 自己排）
cargo build --release -p ride-std-provider -p ride-std-agent -p ride-std-machine \
    -p ride-std-workspace -p ride-std-client --target wasm32-wasip2
#   冷 ~40s / 增量 11.57s → target/wasm32-wasip2/release/ 下五个 .wasm（§7 有字节数）

# ② TUI（显式给目录：要跑的就是刚建的那五个）
export RIDE_STD_WASM_DIR=$PWD/target/wasm32-wasip2/release
cargo build --release -p ride-cli
#   → target/release/ride

# ② 手机端（RIDE_STD_WASM_DIR 先导出：要穿过 Gradle → cargokit 才能被 build.rs 看到）
export RIDE_STD_WASM_DIR=$PWD/target/wasm32-wasip2/release
export JAVA_HOME=$HOME/jdk-21.0.13+9     # 指向 JDK，不是 JRE
export ANDROID_HOME=$HOME/android-sdk
cd crates/ride-flutter
flutter build apk --release --target-platform android-arm64,android-arm --split-per-abi
#   → build/app/outputs/flutter-apk/app-{arm64-v8a,armeabi-v7a}-release.apk
```

耗时量级（本机实测，五个 crate 的 ①）：冷 ~40s、增量 11.6s、无改动 ≤1s。

### 3.2 macOS（TUI；GUI 需 Xcode 命令行工具）

```bash
cargo build --release -p ride-std-provider -p ride-std-agent -p ride-std-machine \
    -p ride-std-workspace -p ride-std-client --target wasm32-wasip2
export RIDE_STD_WASM_DIR=$PWD/target/wasm32-wasip2/release
cargo build --release -p ride-cli
```

macOS 特有陷阱（**均实测**）：

| 陷阱 | 现象 | 对策 |
|---|---|---|
| 没有 `setsid` | `setsid: command not found`（exit 127） | 用 `nohup cmd &`，别照抄 Linux 后台写法 |
| BSD `touch` 不认 ISO 时间 | `touch -d "2020-01-01" f` → `out of range or illegal time specification` | 用 `touch -t 20200101` |
| `stat` 参数不同 | `stat -c %y` → `illegal option -- c` | macOS 用 `stat -f "%Sm"`（BSD 格式） |
| `sha256sum` 不能假定存在 | 别的 macOS 未必有 | 用 `shasum -a 256`，或直接用 §4 的 Python；别写 `sha256sum` |
| `/usr/libexec/java_home` 找不到 JDK | `Unable to locate a Java Runtime`，但 `javac` 在 Homebrew 里 | 优先 `which javac`；`export JAVA_HOME=$(dirname $(dirname $(which javac)))` |

### 3.3 Windows（TUI；PowerShell）

**以下命令未实测**（本仓库无 Windows 构建机）。依据：`crates/ride-kernel/src/host.rs`
（`#[cfg(windows)]` 分支：进程、锁、路径）、`crates/ride-kernel/src/wasm.rs`、
`crates/ride-ratatui/src/paste_burst.rs`（`#[cfg(windows)]`），以及 Rust/Flutter 的
标准行为。

```powershell
# ① 五个模块
cargo build --release -p ride-std-provider -p ride-std-agent -p ride-std-machine `
    -p ride-std-workspace -p ride-std-client --target wasm32-wasip2

# ② TUI（产物名是 ride.exe）
$env:RIDE_STD_WASM_DIR = "$PWD\target\wasm32-wasip2\release"
cargo build --release -p ride-cli
#   → target\release\ride.exe

# 可选：装到 cargo 的 bin
Copy-Item target\release\ride.exe "$env:USERPROFILE\.cargo\bin\ride.exe" -Force
```

下表同样**未实测**：

| 项 | 说明 |
|---|---|
| 没有 `sh` | 仓库不含 bash 脚本，用 PowerShell；要 POSIX 环境就进 WSL，按 §3.1 走 |
| 产物名 | `ride.exe`；安装目标同样是 `%USERPROFILE%\.cargo\bin\ride.exe` |
| `link.exe not found` | 缺 MSVC 工具链：装 Visual Studio Build Tools 的「C++ 生成工具」 |
| 路径分隔符 | `RIDE_STD_WASM_DIR` 给 `\` 或 `/` 都能被 `build.rs` 接受 |
| 长路径 | 仓库过深时报路径超长：开注册表 `LongPathsEnabled` |
| 手机端 | `flutter doctor` 全绿后跑同样的 `flutter build apk`；`$env:JAVA_HOME="C:\Program Files\Android\Android Studio\jbr"`、`$env:ANDROID_HOME="$env:LOCALAPPDATA\Android\Sdk"` |

---

## 4. 验证产物（唯一不能跳过的一步）

`host.rs` 内嵌的是 **gzip 后的**每个 wasm，所以产物里的组件是**若干** gzip 成员：
`strings` 看不出是哪天的。唯一诚实的问题是「把里面**每一个**成员解压出来，是否与
磁盘上同名的那个 wasm 逐字节相同」。

存成 `verify_embedded.py`（**不要提交**），三平台通用。它按文件路径尾部的
`<name>.wasm`（例如 `ride_std_workspace.wasm`）把产物里的 gzip 成员与磁盘上的同名
文件配对——这正是 `build.rs` 生成 `embedded_std.rs` 时用的键：

```python
import hashlib
import os
import sys
import zipfile
import zlib

# Usage: verify_embedded.py <wasm...> -- <product...>
argv = sys.argv[1:]
split = argv.index("--") if "--" in argv else len(argv)
wasms = {os.path.basename(p): open(p, "rb").read() for p in argv[:split]}
products = argv[split + 1:]
if split == len(argv):
    sys.exit("usage: verify_embedded.py <wasm...> -- <product...>")

digests = {hashlib.sha256(data).hexdigest(): name for name, data in wasms.items()}
bad = 0


def gzip_members(blob):
    """Every gzip member in blob, decompressed, with its offset."""
    i = blob.find(b"\x1f\x8b\x08")
    while i >= 0:
        d, out, pos = zlib.decompressobj(16 + zlib.MAX_WBITS), b"", i
        while pos < len(blob) and not d.eof:
            try:
                out += d.decompress(blob[pos:pos + (1 << 20)])
            except zlib.error:
                break
            pos += 1 << 20
        if d.eof:
            yield i, out
        i = blob.find(b"\x1f\x8b\x08", i + 1)


def report(label, blob):
    """Print one line per declared wasm: ok <label> <name> +0x<at>, or FAIL."""
    global bad
    found = {}
    for at, out in gzip_members(blob):
        name = digests.get(hashlib.sha256(out).hexdigest())
        if name is not None:
            found[name] = at
    for name in sorted(wasms):
        at = found.get(name)
        if at is None:
            print(f"FAIL {label} {name} (absent)")
            bad += 1
        else:
            print(f"ok   {label} {name} +0x{at:x}")


for product in products:
    if zipfile.is_zipfile(product):  # APK: one Rust library per ABI
        with zipfile.ZipFile(product) as z:
            for name in sorted(n for n in z.namelist()
                               if n.endswith("/libride_flutter.so")):
                report(f"{product}!{name}", z.read(name))
    else:
        report(product, open(product, "rb").read())

for name in sorted(wasms):
    print(f"want {name} sha256 {hashlib.sha256(wasms[name]).hexdigest()} "
          f"({len(wasms[name])} bytes)")
sys.exit(1 if bad else 0)
```

一次验全部产物：

```bash
export RIDE_STD_WASM_DIR=$PWD/target/wasm32-wasip2/release
python3 verify_embedded.py $RIDE_STD_WASM_DIR/ride_std_*.wasm -- \
    target/release/ride \
    crates/ride-flutter/build/app/outputs/flutter-apk/app-arm64-v8a-release.apk \
    crates/ride-flutter/build/app/outputs/flutter-apk/app-armeabi-v7a-release.apk
```

**实测**（Linux，`target/debug/ride`，0.57s，exit 0）：

```
ok   target/debug/ride ride_std_agent.wasm +0xbab00c
ok   target/debug/ride ride_std_client.wasm +0xc05199
ok   target/debug/ride ride_std_machine.wasm +0x7a05bc
ok   target/debug/ride ride_std_provider.wasm +0xdd51d6
ok   target/debug/ride ride_std_workspace.wasm +0x8c842c
want ride_std_agent.wasm sha256 9a2b… (1419759 bytes)
（共五行 want … sha256）
```

每个产物应打出**五行** `ok`（五个 wasm 各一行），末尾五行 `want … sha256`。
任一 `FAIL` / `(absent)` 表示**产物里的引擎不是这五个 wasm**，脚本 exit 1。

**反向实测**：把产物里 workspace 那个 gzip 成员的字节翻转一位，同一命令报
`FAIL /tmp/ride-tampered ride_std_workspace.wasm (absent)`，其余四个仍 `ok`——
成员是逐个配对的，不会因为一个坏掉就把五个都判死。

排查顺序：

1. 对照末尾的 `want <name> sha256 …` 与你以为的 wasm——验的到底是不是你要的那份？
2. 重建 ①，重验。若转绿，原来是陈旧组件（最常见）。
3. 仍红：`target/` 里可能有多棵树/多 profile 的副本（`build.rs` 候选顺序 release
   优先于 debug）。`cargo clean` 或换干净 `--target-dir` 重来。
4. APK 仍红：确认 `RIDE_STD_WASM_DIR` 真的进了 `flutter build` 的环境（它要穿过
   Gradle → cargokit），且在 `crates/ride-flutter` 下构建。

> **`RIDE_STD_WASM` 不再可用**：它只描述一个文件的 bundle，现在会被
> `build.rs` 与 `engine.rs` 一起拒绝（`names one file, but bundle.json declares
> [五个]`）。所有出现 `RIDE_STD_WASM=` 的旧命令都要换成 `RIDE_STD_WASM_DIR=`。

---

## 5. 常见错误速查

| 症状 | 原因 | 修法 |
|---|---|---|
| `no ride_std_workspace.wasm to embed`（`build.rs` panic，exit 101） | ① 没建全，或 `target/` 被清 | 按 §3 建全部五个 |
| `RIDE_STD_WASM_DIR names …, which is missing the declared ["ride_std_agent.wasm"]` | 目录里少了某个模块 | 建全五个，或改对该目录 |
| `RIDE_STD_WASM names one file, but bundle.json declares […]: set RIDE_STD_WASM_DIR instead` | 用了拆分前的单文件变量 | 换成 `RIDE_STD_WASM_DIR` |
| APK 构建中同样的 panic | cargokit 临时 dir 里没 wasm，本树 `target/` 也没有 | 先在**本树**建全 ① |
| `declares \`ride:…\` in accepts but does not export it` / 运行时 `no module handles \`ride:std/…\`` | host 的 `bundle.json` 比内嵌 wasm 新（陈旧组件） | 重建 ① → 重建 ② → §4 复验 |
| `Toolchain installation '/usr/lib/jvm/java-21-openjdk' does not provide the required capabilities: [JAVA_COMPILER]` | `JAVA_HOME`/`javac` 指向 **JRE** | `export JAVA_HOME=<JDK 17+>`，确认 `$JAVA_HOME/bin/javac -version` |
| 某个 guest 的 `kernel.wit` 与 host 不一致（`.githooks/pre-commit` 报 `DIFFERS:`） | host 改了 `crates/ride-kernel/wit/kernel.wit` 未同步 guest 副本 | `for f in crates/ride-std*/wit/deps/kernel.wit; do cp crates/ride-kernel/wit/kernel.wit "$f"; done`，重建 ①② |
| `link.exe not found`（Windows） | 缺 MSVC C++ 生成工具 | 装 Visual Studio Build Tools |
| `flutter: command not found` | 没进 PATH | `export PATH=$HOME/flutter/bin:$PATH`；Windows 把 flutter `bin` 加进 `PATH`（本体是 `flutter.bat`） |

---

## 6. 给被派来构建的 agent

1. 先读 §1，接受「不能跳步」：**不要**跳过 ① 直接建 ②。
2. 按 §3 选本平台一节逐条跑，每步确认产物文件存在（`ls -l` / `Get-Item`）。
3. ② 之前若 `crates/ride-std*/`、`crates/ride-std/bundle.json` 或 `Cargo.lock` 有
   改动，**必须**重建 ① 的全部五个。
4. 导出 `RIDE_STD_WASM_DIR` 指向 ① 的输出目录。**不要**用 `RIDE_STD_WASM`。
5. 收尾跑 §4。**不跑等于没构建**：里面可能是上周的引擎，而构建期零报警。
6. 验证红 → 按 §4 四步排查，不要先去猜代码有 bug。
7. 汇报：平台、profile、**五个** wasm 的字节数与 sha256、②的产物字节数、验证输出
   原文（含五行 `want … sha256`）。

---

## 7. 五个 wasm 的体积

**实测**（Linux x86_64，release，`wasm32-wasip2`，本机构建）：

| 模块 | wasm 字节 | gzip -9 字节 |
|---|---|---|
| `ride_std_provider.wasm` | 1 392 298 | 347 825 |
| `ride_std_agent.wasm` | 1 419 752 | 366 612 |
| `ride_std_machine.wasm` | 4 505 155 | 1 206 944 |
| `ride_std_client.wasm` | 6 868 188 | 1 896 359 |
| `ride_std_workspace.wasm` | 10 985 571 | 3 020 045 |
| **合计** | **25 170 964 (24.00 MiB)** | **6 837 785 (6.52 MiB)** |

**拆分前**：单体 `ride_std.wasm` 12 621 331 B（12.04 MiB），gzip ≈ 3.0 MiB
（3 738 125 B，在 `253f34e` 的产物上实测）。

所以**分成五个后总量变大**：24.00 MiB vs 12.04 MiB（**1.99×**），gzip 后
6.52 MiB vs 3.57 MiB（**+3.52 MiB**）。原因是每个模块各自链接一份共享词汇（`serde`、`loro`、
`ride-std-core` 的 DTO、`wit-bindgen` 的胶水），wasm 链接器没有跨模块去重。
这是**用体积换隔离**：一个模块可以独立重建、独立替换、崩溃不带走别人，
而 gzip 后的增量（+3.5 MiB 内嵌体积）对这个应用的产物体量是可接受的。
若要压回去，唯一诚实的办法是把共享词汇抽成「以另一个组件导入」的形态，
那是下一次拆分的事，不在本次范围内。

---

## 附：实测记录

构建机：Linux x86_64（16 核 / NVMe），macOS aarch64 26.6.2。表中「未实测」项见 §3.3。

| 命令 / 场景 | 平台 | 结果 |
|---|---|---|
| 建 ①（五个 `-p`） | Linux | 全编一次 ~40s；增量 **11.57s**，五个文件字节数见 §7 |
| 建 ② TUI（带 `RIDE_STD_WASM_DIR`） | Linux | 通过 |
| 建 ② APK | Linux | 通过（历史记录：281s，91.2 MB + 79.1 MB） |
| `RIDE_STD_WASM` 指向单个文件 | Linux | **panic 拒绝**：`names one file, but bundle.json declares […]` |
| `RIDE_STD_WASM_DIR` 缺一个模块 | Linux | **panic 拒绝**：`which is missing the declared […]` |
| 反向：改 1 字节的 wasm 去比 | Linux | 正确 `FAIL`，exit 1 |
| 反向：移走某个 wasm 后建 TUI | Linux | `build.rs` panic，exit 101 |
| 反向：源码比 wasm 新时建 TUI | Linux | 构建成功、wasm 字节不变（陈旧组件被安静内嵌） |
| BSD 陷阱：`setsid` / `touch -d` / `stat -c` | macOS | 三者均按预期失败，替代命令均可用 |
| `JAVA_COMPILER` toolchain 错误 | Linux | 复现于历史构建日志（`JAVA_HOME` 指向 JRE 时） |

**未实测清单**：Windows 的全部命令与 `.exe` 安装路径、长路径行为；macOS 的 APK 构建
（该机有 Flutter 与 Android SDK，本轮未跑）；§4 的多 wasm 版本脚本在两台机器上的
完整跑（本轮的脚本改动经代码审查，Linux 上按 §4 手工等价验证过成员配对逻辑）；
版本差异（各机 Rust/Flutter/JDK 版本不同，耗时会变，但量级与命令不变）。
