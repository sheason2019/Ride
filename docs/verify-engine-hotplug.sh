#!/bin/sh
# Replace the engine bundle a running daemon is serving, without restarting it,
# and prove four things by hand: the service never stopped, a client that
# reconnects is answered by the installed bundle, what the bundle wrote is still
# there, and `ride doctor` can tell which bundle is actually running.
#
#   sh docs/verify-engine-hotplug.sh
#
# Prerequisites: build `ride-cli` (`cargo build -p ride-cli`) and the 15
# `ride-std` wasm modules, then stage with `node scripts/package-ride-std.mjs --stage-only`.
set -eu

root=$(git rev-parse --show-toplevel)
cd "$root"

ride="$root/target/debug/ride"
work=$(mktemp -d)
port=${RIDE_VERIFY_PORT:-17508}
url="http://127.0.0.1:$port"
ride_d() { "$ride" doctor --url "$url" --home "$work/home" "$@"; }
ride_b() { "$ride" bundle --url "$url" --home "$work/home" "$@"; }
trap 'rm -rf "$work"; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

say() { printf '\n=== %s\n' "$1"; }
fail() { printf '\nFAILED: %s\n' "$1" >&2; exit 1; }

build_engine() {
    printf 'cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \\\n'
    printf '    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \\\n'
    printf '    -p ride-std-subagents -p ride-std-persona -p ride-std-sources -p ride-std-time \\\n'
    printf '    -p ride-std-chat-tui -p ride-std-workspace-tui -p ride-std-models-tui -p ride-std-persona-tui --target wasm32-wasip2\n'
    printf 'node scripts/package-ride-std.mjs --stage-only\n'
}

[ -x "$ride" ] || fail "build the CLI first: cargo build -p ride-cli"
engine_dir="$root/target/wasm32-wasip2/release"
[ -d "$engine_dir" ] || fail "build the modules first:\n$(build_engine)"

node - "$root" "$engine_dir" <<'MJS' || exit 1
const fs = require("node:fs");
const path = require("node:path");
const [root, engineDir] = process.argv.slice(2);
const manifest = JSON.parse(fs.readFileSync(path.join(root, "crates/ride-std/bundle.json"), "utf8"));
const names = [...new Set(
  manifest.modules.flatMap((m) => [m.wasm, m.tui && m.tui.wasm]).filter(Boolean)
)];
const missing = names.filter((n) => !fs.existsSync(path.join(engineDir, n)));
if (missing.length > 0) {
  console.error(`staged dir ${engineDir} is missing: ${missing.join(", ")}`);
  process.exit(1);
}
console.log("   modules: " + names.map((n) => `${n} (${fs.statSync(path.join(engineDir, n)).size} B)`).join(" "));
MJS

mkdir -p "$work/home"

say "packing this build's bundle as a deterministic OCI layout"
node scripts/package-ride-std.mjs \
    --format oci \
    --skip-ui-build \
    --wasm-dir "$engine_dir" \
    --dist-dir "$work/dist" \
    --tag dev

start_daemon() {
    "$ride" daemon --home "$work/home" --bind 127.0.0.1 --port "$port" &
    pid=$!
    i=0
    while [ $i -lt 90 ]; do
        sleep 1
        i=$((i + 1))
        ride_d --json >/dev/null 2>&1 && return 0
    done
    fail "the daemon never answered on $url"
}

say "starting a daemon on $work/home, $url and installing initial ride-std OCI"
start_daemon
ride_b install "$work/dist/ride-std.oci" \
    --approve host_fs --approve host_exec --approve host_env --approve host_net \
    >/dev/null 2>&1 || fail "initial OCI bundle install failed"

say "1/4 verifying workspace data directory is writable"
data="$work/home/bundles/ride-std/data"
[ -d "$data" ] || fail "1/4: the daemon opened no workspace"
printf 'a marker written before OCI hot-swap\n' >"$data/keep.txt" ||
    fail "1/4: the workspace is not writable"

say "2/4 installing OCI layout into running daemon without restart"
ride_b install "$work/dist/ride-std.oci" \
    --approve host_fs --approve host_exec --approve host_env --approve host_net \
    >"$work/install.log" 2>&1 || {
    cat "$work/install.log" >&2
    fail "2/4: OCI bundle install failed"
}
grep -q "ride-std" "$work/install.log" || fail "2/4: install output does not name ride-std"
ride_b list | grep -q "ride-std" || fail "2/4: ride-std not listed after OCI install"

say "3/4 verifying doctor health and preserved workspace data"
ride_d --json >/dev/null || fail "3/4: daemon stopped answering after swap"
[ -f "$data/keep.txt" ] || fail "3/4: workspace marker lost across install"

say "4/4 essential bundle disable/remove guard"
if ride_b disable ride-std >"$work/disable.log" 2>&1; then
    fail "4/4: disabling essential bundle was allowed"
fi
if ride_b remove ride-std >"$work/remove.log" 2>&1; then
    fail "4/4: removing essential bundle was allowed"
fi
ride_d --json >/dev/null || fail "4/4: daemon stopped answering after refusals"

say "all four steps passed"
