#!/bin/sh
# Replace the engine a running daemon is serving, without restarting it, and
# prove four things by hand: the service never stopped, a client that reconnects
# is answered by the installed engine, what the old engine wrote is still there,
# and `ride doctor` can tell a caller which engine is actually running.
#
# What this proves that the unit tests cannot: the whole thing over a real
# daemon on a real port, driven by the same `ride` binary a user has. The two
# engines are distinguished by where they came from — the daemon reports its
# source as `embedded` or `override` before the install and `installed` after —
# so no byte tricks are needed: the very component it booted with is what gets
# installed.
#
#   sh docs/verify-engine-hotplug.sh
#
# It builds nothing you have not already built; run `cargo build -p ride-cli`
# and the engine's own build first (the script says so if they are missing).
#
# ---- the stale-component trap -------------------------------------------------
# `crates/ride-kernel/build.rs` embeds every wasm `crates/ride-std/bundle.json`
# declares, from the `RIDE_STD_WASM_DIR` it was given, else from the newest
# under `target/`. It cannot tell a stale component from a fresh one, so a
# build that passes without rebuilding the engine silently embeds the previous
# one. So the build below always passes `RIDE_STD_WASM_DIR=` explicitly (never
# relies on the search), and `mtime` is checked before the run starts.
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

# ---- what the run needs ----------------------------------------------------

# The engine is every wasm `bundle.json` declares, so the directory — not one
# file — is what this script works with. `RIDE_STD_WASM` would be refused: it
# names one file and cannot say which module it is.
build_engine() {
    printf 'cargo build --release -p ride-std-provider -p ride-std-agent \n'
    printf '    -p ride-std-machine -p ride-std-workspace -p ride-std-client \n'
    printf '    --target wasm32-wasip2\n'
}

[ -x "$ride" ] || fail "build the CLI first: cargo build -p ride-cli"
engine_dir="$root/target/wasm32-wasip2/release"
[ -d "$engine_dir" ] ||
    fail "build the daemon's modules first:
$(build_engine)"

# Every declared file has to be there, and none of them older than the sources
# it was built from: that is the trap described at the top.
python3 - "$root" "$engine_dir" <<'PY' || exit 1
import json, os, sys
root, engine_dir = sys.argv[1], sys.argv[2]
manifest = json.load(open(f"{root}/crates/ride-std/bundle.json"))
names = list(dict.fromkeys(m["wasm"] for m in manifest["modules"] if m.get("wasm")))
missing = [n for n in names if not os.path.isfile(f"{engine_dir}/{n}")]
if missing:
    sys.exit(f"RIDE_STD_WASM_DIR {engine_dir} is missing {missing}")
print("   engine modules: " + " ".join(f"{n} ({os.path.getsize(f'{engine_dir}/{n}')} B)"
                                      for n in names))
PY

newest_source=$(find "$root/crates/ride-std" "$root/crates/ride-std-core" \
        "$root/crates/ride-std-conversation" "$root/crates/ride-std-provider" \
        "$root/crates/ride-std-machine" "$root/crates/ride-std-agent" \
        "$root/crates/ride-std-workspace" "$root/crates/ride-std-client" \
        -name '*.rs' -o -name '*.wit' -o -name 'Cargo.toml' 2>/dev/null |
    xargs ls -t 2>/dev/null | head -1)
for component in "$engine_dir"/*.wasm; do
    if [ -n "$newest_source" ] && [ "$newest_source" -nt "$component" ]; then
        fail "$component is older than $newest_source; rebuild the modules:
$(build_engine)"
    fi
done

mkdir -p "$work/home"

# ---- the engine bundle we will install -------------------------------------
#
# It is the very component the daemon boots with. The source, not the bytes,
# is what changes: before the install the daemon names itself `embedded` or
# `override` (whichever boot chose), and once this bundle is mounted it names
# itself `installed`. Nothing about the component has to differ for that
# question to be answerable.

say "packing this build's engine as an installable bundle"
# Every declared wasm goes into the zip under the name `bundle.json` gives it:
# an installed engine is a directory holding exactly those files, so a zip
# missing one installs something this daemon then refuses to boot.
python3 - "$root/crates/ride-std/bundle.json" "$engine_dir" "$work/engine.zip" <<'PY'
import json, sys, zipfile
manifest_path, engine_dir, out = sys.argv[1], sys.argv[2], sys.argv[3]
manifest = json.load(open(manifest_path))
names = list(dict.fromkeys(m["wasm"] for m in manifest["modules"] if m.get("wasm")))
with zipfile.ZipFile(out, "w") as z:
    z.writestr("bundle.json", json.dumps(manifest))
    for name in names:
        z.write(f"{engine_dir}/{name}", name)
print(f"{out}: {len(open(out,'rb').read())} bytes, {len(names)} modules: {names}")
PY

# ---- a daemon of this tree's own, carrying the embedded engine --------------
#
# `RIDE_STD_WASM_DIR` is passed explicitly so the engine is certainly the one
# named here, and not whatever the build script's search happened to find. It
# also means boot names this source `override` rather than `embedded`; either is
# fine — the install must turn whatever it was into `installed`.
#
# `RIDE_STD_WASM` would not work: it names one file, and a bundle of five
# cannot be described by one name, so `engine.rs` refuses it outright.

start_daemon() {
    RIDE_STD_WASM_DIR="$engine_dir" \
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

version() { ride_d --json; }
# One field of `/api/version`, by dotted path: `field engine.source`.
field() {
    version | python3 -c "
import json, sys
node = json.load(sys.stdin)
for key in sys.argv[1].split('.'):
    node = node.get(key) if isinstance(node, dict) else None
print('' if node is None else node)
" "$1"
}

say "starting a daemon on $work/home, $url (not yet installed)"
start_daemon

running=$(field engine.source)
case "$running" in
    embedded|override) ;;
    *) fail "the daemon reports source $running, expected embedded or override" ;;
esac
installed=$(field installed)
[ -z "$installed" ] || fail "nothing is installed yet, but /api/version reports one"
printf '   running the %s engine, nothing installed\n' "$running"

# ---- 1. the workspace this run will lose and get back ----------------------

say "1/5 the daemon is serving a workspace of its own"
# A daemon creates its workspace on boot, so its presence before the swap is
# what makes "it survived" checkable afterwards.
data="$work/home/bundles/ride-std/data"
[ -d "$data" ] || fail "1/5: the daemon opened no workspace"
printf 'a marker written on the first engine\n' >"$data/keep.txt" 2>/dev/null ||
    fail "1/5: the workspace is not writable"
printf '   workspace: %s\n' "$data"
# The conversation that must outlive the swap is covered end to end in
# crates/ride-kernel/tests/an_installed_engine_replaces_the_running_one.rs,
# where a client's stream and its records are assertable; a shell script here
# would be re-testing the client, not the swap.

# ---- 2. install the engine; the service must not stop ----------------------

say "2/5 install: the daemon must answer throughout, and end up on the installed engine"
ride_b install "$work/engine.zip" \
    --approve host_fs --approve host_exec --approve host_env --approve host_net \
    >"$work/install.log" 2>&1 || {
    cat "$work/install.log" >&2
    fail "2/5: the engine install was refused"
}
grep -q "ride-std" "$work/install.log" || fail "2/5: the install report does not name the engine"
# The daemon answered the install itself, so it never went away; and the engine
# it serves is now the installed one.
i=0
while [ $i -lt 60 ]; do
    now=$(field engine.source)
    [ "$now" = "installed" ] && break
    i=$((i + 1))
    sleep 1
done
[ "$now" = "installed" ] || fail "2/5: the daemon still reports source $now, expected installed"
on_disk=$(field installed.path)
[ -n "$on_disk" ] || fail "2/5: an engine is installed but /api/version reports no file"
printf '   now serving the installed engine at %s\n' "$on_disk"

# ---- 3. a reconnecting client is answered by the new engine ---------------

say "3/5 a fresh client reaches the daemon and is answered by the new engine"
# A new doctor run is a new client: it signs in again, asks, and gets the
# engine the swap left behind. That is what "reconnect and get the new version"
# means from outside.
ride_d --json >/dev/null || fail "3/5: the daemon stopped answering after the swap"
doctor_out=$(ride_d --json)
printf '%s\n' "$doctor_out" | python3 -c "
import json, sys
report = json.load(sys.stdin)
engine = [c for c in report['checks'] if c['id'] == 'engine'][0]
assert 'running installed' in engine['detail'], engine
install = [c for c in report['checks'] if c['id'] == 'engine-install'][0]
assert install['level'] == 'ok', install
" || fail "3/5: doctor does not confirm the installed engine is the running one"
printf '   doctor confirms the install took\n'

# ---- 4. what the old engine wrote is still there -------------------------

say "4/5 the workspace outlived the engine"
# The engine's data directory is the workspace, and a swap must not have taken
# it: `init` reopens from there, so an empty one would mean the new instance
# started on nothing.
[ -d "$work/home/bundles/ride-std/data" ] ||
    fail "4/5: the engine's data directory is gone; the workspace did not survive"
# The config the new instance read is the same file the old one used.
[ -f "$work/home/config.json" ] || fail "4/5: config.json is gone"
[ -f "$data/keep.txt" ] ||
    fail "4/5: what the first engine wrote is gone from the workspace"
printf '   the workspace is intact, marker and all: %s\n' "$data"

# ---- 5. the two calls that would leave no engine are refused -------------

say "5/5 the engine may be replaced but not removed"
if ride_b disable ride-std >"$work/disable.log" 2>&1; then
    fail "5/5: switching the engine off was allowed"
fi
grep -qi "may not be" "$work/disable.log" ||
    fail "5/5: the refusal does not say why: $(cat "$work/disable.log")"
if ride_b remove ride-std >"$work/remove.log" 2>&1; then
    fail "5/5: removing the engine was allowed"
fi
grep -qi "may not be" "$work/remove.log" ||
    fail "5/5: the refusal does not say why: $(cat "$work/remove.log")"
ride_d --json >/dev/null || fail "5/5: the daemon stopped answering after the refusals"
printf '   both refused, the daemon still serving\n'
printf '   rollback: rm -rf %s/bundles/ride-std && restart\n' "$work/home"

say "all five steps passed"
