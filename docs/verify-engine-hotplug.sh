#!/bin/sh
# Pack and hot-install `ride-std` / `ride-std-ext` OCI modules into a running
# Zenoh central without restarting it.
#
#   sh docs/verify-engine-hotplug.sh
#
# Prerequisites: build `ride-cli` (`cargo build -p ride-cli`) and the WASM
# modules, then run `node scripts/package-ride-std.mjs --module all`.
set -eu

root=$(git rev-parse --show-toplevel)
cd "$root"

ride="$root/target/debug/ride"
work=$(mktemp -d)
port=${RIDE_VERIFY_PORT:-17508}
url="http://127.0.0.1:$port"
ride_d() { "$ride" doctor --url "$url" --home "$work/home" "$@"; }
ride_b() { "$ride" module --url "$url" --home "$work/home" "$@"; }
trap 'rm -rf "$work"; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

say() { printf '\n=== %s\n' "$1"; }
fail() { printf '\nFAILED: %s\n' "$1" >&2; exit 1; }

[ -x "$ride" ] || fail "build the CLI first: cargo build -p ride-cli"
engine_dir="$root/target/wasm32-wasip3/release"
[ -d "$engine_dir" ] || fail "build wasm modules first (see BUILD.md §1)"

mkdir -p "$work/home"

say "packing ride-std and ride-std-ext OCI layouts"
node scripts/package-ride-std.mjs \
    --module all \
    --skip-ui-build \
    --wasm-dir "$engine_dir" \
    --dist-dir "$work/dist" \
    --tag dev

start_central() {
    "$ride" central --home "$work/home" --bind 127.0.0.1 --port "$port" &
    pid=$!
    i=0
    while [ $i -lt 90 ]; do
        sleep 1
        i=$((i + 1))
        ride_d --json >/dev/null 2>&1 && return 0
    done
    fail "the central never answered on $url"
}

say "starting central on $work/home, $url and installing ride-std OCI"
start_central
ride_b install "$work/dist/ride-std.oci" \
    --approve kernel/host/fs --approve kernel/host/exec --approve kernel/host/env \
    >/dev/null 2>&1 || fail "initial OCI module install failed"

say "1/3 hot-reinstalling ride-std OCI without restart"
ride_b install "$work/dist/ride-std.oci" \
    --approve kernel/host/fs --approve kernel/host/exec --approve kernel/host/env \
    >"$work/install.log" 2>&1 || {
    cat "$work/install.log" >&2
    fail "1/3: OCI module reinstall failed"
}
ride_b list | grep -q "ride-std" || fail "1/3: ride-std not listed after reinstall"

say "2/3 installing ride-std-ext OCI"
ride_b install "$work/dist/ride-std-ext.oci" >/dev/null 2>&1 || fail "2/3: ride-std-ext install failed"

say "3/3 verifying central health via doctor"
ride_d --json >/dev/null || fail "3/3: central stopped answering after swap"

say "all three steps passed"
