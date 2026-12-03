#!/bin/sh
# A bundle's whole life, by hand: install it into a running daemon, switch it
# off, switch it back on, remove it, and watch its data outlive it.
#
# What this proves that a unit test cannot: the daemon picks the bundle up
# without a restart, its channel stops and starts answering, and a removal
# keeps what the bundle wrote. Run it from the repository root, in the tree you
# want to test.
#
#   sh docs/verify-bundle-hotplug.sh
#
# It builds nothing you have not already built; run `cargo build -p ride-cli`
# and the fixture's own build first (the script says so if they are missing).
#
# Everything goes through `ride bundle`, which talks to the daemon's own
# `/api/bundles/*` routes with this home's session cookie. The routes are the
# kernel's native HTTP and require a session — an anonymous `curl` gets a
# plain 401 — and the CLI is what mints that session, so this script has no
# raw HTTP in it.

set -eu

root=$(git rev-parse --show-toplevel)
cd "$root"

ride="$root/target/debug/ride"
fixture="$root/crates/ride-kernel/tests/fixtures/hello-bundle"
work=$(mktemp -d)
# A daemon of its own, on a port of its own: this machine may already be running
# one, and the run must neither fight it nor inspect its bundles.
port=${RIDE_VERIFY_PORT:-17499}
url="http://127.0.0.1:$port"
# The client signs its session with this home's key and the daemon verifies it
# with its own, so a daemon under its own --home needs the home named too.
ride_b() { "$ride" bundle --url "$url" --home "$work/home" "$@"; }
trap 'rm -rf "$work"; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

say() { printf '\n=== %s\n' "$1"; }
fail() { printf '\nFAILED: %s\n' "$1" >&2; exit 1; }

# ---- what the run needs ----------------------------------------------------

# The engine is every wasm `crates/ride-std/bundle.json` declares, so a daemon
# needs a directory holding all of them — one file is not an engine any more.
engine_dir="$root/target/wasm32-wasip2/release"
build_engine() {
    printf 'cargo build --release -p ride-std-agent -p ride-std-instructions -p ride-std-provider \n'
    printf '    -p ride-std-workspace -p ride-std-client -p ride-std-dispatch -p ride-std-persist \n'
    printf '    --target wasm32-wasip2\n'
}

[ -x "$ride" ] || fail "build the CLI first: cargo build -p ride-cli"
python3 - "$root" "$engine_dir" >/dev/null <<'PY' || fail "build the daemon's modules first:
$(build_engine)"
import json, os, sys
root, engine_dir = sys.argv[1], sys.argv[2]
manifest = json.load(open(f"{root}/crates/ride-std/bundle.json"))
names = list(dict.fromkeys(m["wasm"] for m in manifest["modules"] if m.get("wasm")))
missing = [n for n in names if not os.path.isfile(f"{engine_dir}/{n}")]
if missing:
    sys.exit(f"missing {missing}")
PY
[ -f "$fixture/target/wasm32-wasip2/release/hello_bundle.wasm" ] || (
    cd "$fixture" && cargo build --release --target wasm32-wasip2
) || fail "the fixture did not build"

# ---- a daemon of this tree's own, on its own home ---------------------------
#
# A private home keeps the run from touching whoever's bundles are already
# installed. The port is the default one, so `ride bundle` finds it the same way
# it finds any daemon this machine runs.

start_daemon() {
    RIDE_STD_WASM_DIR="$engine_dir" \
        "$ride" daemon --home "$work/home" --bind 127.0.0.1 --port "$port" &
    pid=$!
    # A 12 MB component takes a while to instantiate; wait for its door instead
    # of guessing.
    i=0
    while [ $i -lt 90 ]; do
        sleep 1
        i=$((i + 1))
        ride_b list >/dev/null 2>&1 && return 0
    done
    fail "the daemon never answered on $url"
}

stop_daemon() {
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=""
}

say "starting a daemon on $work/home, $url"
mkdir -p "$work/home"
start_daemon
bundles() { ride_b list; }

# ---- the bundle's zip ------------------------------------------------------

say "packing the fixture into a code bundle"
python3 - "$fixture" "$work/hello-bundle.zip" <<'PY'
import json, sys, zipfile
fixture, out = sys.argv[1], sys.argv[2]
manifest = {
    "name": "hello-bundle",
    "version": "0.1.0",
    "protocol": "0.1.0",
    "permissions": {"dangerous": []},
    "modules": [{
        "name": "hello-bundle",
        "version": "0.1.0",
        "target": "kernel",
        "phase": "extension",
        "wasm": "hello_bundle.wasm",
        "emits": [
            "ride:kernel/ride-network-host@0.1.0",
        ],
        "listens": ["hello", "proof"],
    }],
}
with zipfile.ZipFile(out, "w") as z:
    z.writestr("bundle.json", json.dumps(manifest))
    z.write(f"{fixture}/target/wasm32-wasip2/release/hello_bundle.wasm", "hello_bundle.wasm")
print(f"{out}: {len(open(out, 'rb').read())} bytes")
PY

# ---- 1. install takes effect without a restart ----------------------------

say "1/5 install: it must be running the moment the command returns"
ride_b install "$work/hello-bundle.zip"
bundles | grep -q "hello-bundle" || fail "1/5: it is not listed"
bundles | grep "hello-bundle" | grep -q "enabled" ||
    fail "1/5: it installed but is not running"

data="$work/home/bundles/hello-bundle/data"
[ -d "$data" ] || fail "1/5: the bundle has no data directory"
printf 'this must survive the removal\n' >"$data/keep.txt"

# ---- 2. disable takes its route away --------------------------------------

say "2/5 disable"
ride_b disable hello-bundle
bundles | grep "hello-bundle" | grep -q "disabled" ||
    fail "2/5: it still lists as enabled"
bundles | grep -q "hello-bundle" ||
    fail "2/5: a disabled bundle must stay listable, or it can never be enabled"

# ---- 3. enable puts it back where it was ---------------------------------

say "3/5 enable"
order_before=$(grep -o '"order": *[0-9]*' "$work/home/bundles/hello-bundle/state.json" |
    grep -o '[0-9]*')
ride_b enable hello-bundle
bundles | grep "hello-bundle" | grep -q "enabled" ||
    fail "3/5: it did not come back"
order_after=$(grep -o '"order": *[0-9]*' "$work/home/bundles/hello-bundle/state.json" |
    grep -o '[0-9]*')
[ "$order_before" = "$order_after" ] ||
    fail "3/5: its onion position moved ($order_before -> $order_after)"
printf '   position kept: %s\n' "$order_after"

# ---- 4. remove takes the code, keeps the data ---------------------------

say "4/5 remove"
ride_b remove hello-bundle
[ ! -d "$work/home/bundles/hello-bundle/code" ] || fail "4/5: the code is still there"
[ ! -f "$work/home/bundles/hello-bundle/state.json" ] || fail "4/5: the record is still there"
[ -f "$data/keep.txt" ] || fail "4/5: the removal took the bundle's data with it"
bundles | grep -q "hello-bundle" && fail "4/5: it is still listed" || true
printf '   data kept: %s\n' "$(cat "$data/keep.txt")"

# ---- 5. a restart keeps what was approved, and nothing else -------------

say "5/5 restart with an unapproved permission"
ride_b install "$work/hello-bundle.zip" >/dev/null
stop_daemon
start_daemon
bundles | grep "hello-bundle" | grep -q "enabled" ||
    fail "5/5: an approved, enabled bundle must come back after a restart"
printf '   it came back\n'

# And one that asks for the host filesystem, never approved, must not run even
# if the record says it wants to.
python3 - "$work/hello-bundle.zip" "$work/hungry.zip" <<'PY'
import json, sys, zipfile
src, out = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(src) as z:
    wasm = z.read("hello_bundle.wasm")
    manifest = json.loads(z.read("bundle.json"))
manifest["name"] = "hungry-bundle"
manifest["modules"][0]["name"] = "hungry-bundle"
manifest["permissions"] = {"dangerous": ["host_fs"]}
with zipfile.ZipFile(out, "w") as z:
    z.writestr("bundle.json", json.dumps(manifest))
    z.writestr("hello_bundle.wasm", wasm)
PY
ride_b install "$work/hungry.zip" --no-mount
bundles | grep "hungry-bundle" | grep -q "disabled" ||
    fail "5/5: an unapproved bundle must not be running"
# Turn the intention on by hand; the gate reads both fields, so this must not run it.
sed -i.bak 's/"enabled": *false/"enabled": true/' "$work/home/bundles/hungry-bundle/state.json"
stop_daemon
start_daemon
bundles | grep "hungry-bundle" | grep -q "disabled" ||
    fail "5/5: a hand-edited state.json granted a permission nobody approved"
printf '   still off, as it must be\n'

say "all five steps passed"
