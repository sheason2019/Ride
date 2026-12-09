#!/bin/sh
# A bundle's whole life, by hand: install an OCI layout bundle into a running
# daemon, switch it off, switch it back on, remove it, and watch its data
# outlive it.
#
#   sh docs/verify-bundle-hotplug.sh
set -eu

root=$(git rev-parse --show-toplevel)
cd "$root"

ride="$root/target/debug/ride"
fixture="$root/crates/ride-kernel/tests/fixtures/hello-bundle"
work=$(mktemp -d)
port=${RIDE_VERIFY_PORT:-17499}
url="http://127.0.0.1:$port"
ride_b() { "$ride" bundle --url "$url" --home "$work/home" "$@"; }
trap 'rm -rf "$work"; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

say() { printf '\n=== %s\n' "$1"; }
fail() { printf '\nFAILED: %s\n' "$1" >&2; exit 1; }

engine_dir="$root/target/wasm32-wasip2/release"
[ -x "$ride" ] || fail "build the CLI first: cargo build -p ride-cli"
[ -f "$engine_dir/bundle.json" ] || fail "stage RIDE_BUNDLE_DIR first: node scripts/package-ride-std.mjs --stage-only"
[ -f "$fixture/target/wasm32-wasip2/release/hello_bundle.wasm" ] || (
    cd "$fixture" && cargo build --release --target wasm32-wasip2
) || fail "the fixture did not build"

start_daemon() {
    RIDE_BUNDLE_DIR="$engine_dir" \
        "$ride" daemon --home "$work/home" --bind 127.0.0.1 --port "$port" &
    pid=$!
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

pack_oci_layout() {
    node - "$1" "$2" "$3" "$4" <<'MJS'
const fs = require("node:fs");
const path = require("node:path");
const { createHash } = require("node:crypto");
const [fixtureDir, outDir, bundleName, dangerousJson] = process.argv.slice(2);
const wasm = fs.readFileSync(path.join(fixtureDir, "target/wasm32-wasip2/release/hello_bundle.wasm"));
const manifest = {
  name: bundleName,
  version: "0.1.0",
  protocol: "0.1.0",
  permissions: { dangerous: JSON.parse(dangerousJson) },
  modules: [{
    name: bundleName,
    version: "0.1.0",
    target: "kernel",
    phase: "extension",
    wasm: "hello_bundle.wasm",
    emits: ["ride:kernel/ride-network-host@0.1.0"],
    listens: ["hello", "proof"],
  }],
};
const configBytes = Buffer.from(JSON.stringify(manifest), "utf8");
const blobsDir = path.join(outDir, "blobs", "sha256");
fs.mkdirSync(blobsDir, { recursive: true });
const writeBlob = (buf) => {
  const hex = createHash("sha256").update(buf).digest("hex");
  fs.writeFileSync(path.join(blobsDir, hex), buf);
  return { digest: `sha256:${hex}`, size: buf.length };
};
const cfg = writeBlob(configBytes);
const layer = writeBlob(wasm);
const ociManifest = {
  schemaVersion: 2,
  mediaType: "application/vnd.oci.image.manifest.v1+json",
  artifactType: "application/vnd.ride.bundle.v1",
  config: { mediaType: "application/vnd.ride.bundle.config.v1+json", ...cfg },
  layers: [{ mediaType: "application/wasm", ...layer, annotations: { "org.opencontainers.image.title": "hello_bundle.wasm" } }],
};
const manDesc = writeBlob(Buffer.from(JSON.stringify(ociManifest, null, 2) + "\n", "utf8"));
fs.writeFileSync(path.join(outDir, "oci-layout"), JSON.stringify({ imageLayoutVersion: "1.0.0" }) + "\n");
fs.writeFileSync(path.join(outDir, "index.json"), JSON.stringify({
  schemaVersion: 2,
  mediaType: "application/vnd.oci.image.index.v1+json",
  manifests: [{ mediaType: "application/vnd.oci.image.manifest.v1+json", ...manDesc, annotations: { "org.opencontainers.image.ref.name": "0.1.0" } }],
}, null, 2) + "\n");
MJS
}

say "packing the fixture into an OCI layout bundle"
pack_oci_layout "$fixture" "$work/hello-bundle.oci" "hello-bundle" "[]"

say "1/5 install: it must be running the moment the command returns"
ride_b install "$work/hello-bundle.oci"
bundles | grep -q "hello-bundle" || fail "1/5: it is not listed"
bundles | grep "hello-bundle" | grep -q "enabled" ||
    fail "1/5: it installed but is not running"

data="$work/home/bundles/hello-bundle/data"
[ -d "$data" ] || fail "1/5: the bundle has no data directory"
printf 'this must survive the removal\n' >"$data/keep.txt"

say "2/5 disable"
ride_b disable hello-bundle
bundles | grep "hello-bundle" | grep -q "disabled" ||
    fail "2/5: it still lists as enabled"

say "3/5 enable"
order_before=$(grep -o '"order": *[0-9]*' "$work/home/bundles/hello-bundle/state.json" | grep -o '[0-9]*')
ride_b enable hello-bundle
bundles | grep "hello-bundle" | grep -q "enabled" || fail "3/5: it did not come back"
order_after=$(grep -o '"order": *[0-9]*' "$work/home/bundles/hello-bundle/state.json" | grep -o '[0-9]*')
[ "$order_before" = "$order_after" ] || fail "3/5: order moved ($order_before -> $order_after)"

say "4/5 remove"
ride_b remove hello-bundle
[ ! -d "$work/home/bundles/hello-bundle/code" ] || fail "4/5: the code is still there"
[ ! -f "$work/home/bundles/hello-bundle/state.json" ] || fail "4/5: the record is still there"
[ -f "$data/keep.txt" ] || fail "4/5: the removal took the bundle's data with it"

say "5/5 restart with an unapproved permission"
ride_b install "$work/hello-bundle.oci" >/dev/null
stop_daemon
start_daemon
bundles | grep "hello-bundle" | grep -q "enabled" ||
    fail "5/5: an approved, enabled bundle must come back after a restart"

pack_oci_layout "$fixture" "$work/hungry.oci" "hungry-bundle" '["host_fs"]'
ride_b install "$work/hungry.oci" --no-mount
bundles | grep "hungry-bundle" | grep -q "disabled" ||
    fail "5/5: an unapproved bundle must not be running"
sed -i.bak 's/"enabled": *false/"enabled": true/' "$work/home/bundles/hungry-bundle/state.json"
stop_daemon
start_daemon
bundles | grep "hungry-bundle" | grep -q "disabled" ||
    fail "5/5: a hand-edited state.json granted a permission nobody approved"

say "all five steps passed"
