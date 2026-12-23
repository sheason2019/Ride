#!/bin/sh
# A module bundle's whole life, by hand: install an OCI layout bundle into a
# running Zenoh daemon, switch it off, switch it back on, remove it, and watch
# its data outlive it.
#
#   sh docs/verify-bundle-hotplug.sh
set -eu

root=$(git rev-parse --show-toplevel)
cd "$root"

ride="$root/target/debug/ride"
fixture="$root/crates/ride-kernel/tests/fixtures/hello-bundle"
work=$(mktemp -d)
port=${RIDE_VERIFY_PORT:-17499}
url="tcp/127.0.0.1:$port"
ride_b() { "$ride" bundle --url "$url" --home "$work/home" "$@"; }
trap 'rm -rf "$work"; [ -n "${pid:-}" ] && kill "$pid" 2>/dev/null || true' EXIT

say() { printf '\n=== %s\n' "$1"; }
fail() { printf '\nFAILED: %s\n' "$1" >&2; exit 1; }

[ -x "$ride" ] || fail "build the CLI first: cargo build -p ride-cli"
[ -f "$fixture/target/wasm32-wasip3/release/hello_bundle.wasm" ] || (
    cd "$fixture" && cargo build --release --target wasm32-wasip3
) || fail "the fixture did not build"

start_daemon() {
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
const [fixtureDir, outDir, moduleId, dangerousJson] = process.argv.slice(2);
const wasm = fs.readFileSync(path.join(fixtureDir, "target/wasm32-wasip3/release/hello_bundle.wasm"));
const manifest = {
  id: moduleId,
  version: "0.1.0",
  protocol: "0.1.2",
  wasm: "hello_bundle.wasm",
  capabilities: ["rpc:self"],
  permissions: { dangerous: JSON.parse(dangerousJson) },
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
pack_oci_layout "$fixture" "$work/hello-bundle.oci" "local/hello-bundle" "[]"

say "1/5 install: it must be running the moment the command returns"
ride_b install "$work/hello-bundle.oci"
bundles | grep -q "local/hello-bundle" || fail "1/5: it is not listed"
bundles | grep "local/hello-bundle" | grep -q "enabled" ||
    fail "1/5: it installed but is not running"

data=$(find "$work/home/bundles" -maxdepth 2 -name data -type d | head -n 1)
[ -n "$data" ] && [ -d "$data" ] || fail "1/5: the module has no data directory"
printf 'this must survive the removal\n' >"$data/keep.txt"

say "2/5 disable"
ride_b disable local/hello-bundle
bundles | grep "local/hello-bundle" | grep -q "disabled" ||
    fail "2/5: it still lists as enabled"

say "3/5 enable"
ride_b enable local/hello-bundle
bundles | grep "local/hello-bundle" | grep -q "enabled" || fail "3/5: it did not come back"

say "4/5 remove"
ride_b remove local/hello-bundle
[ -f "$data/keep.txt" ] || fail "4/5: the removal took the module's data with it"

say "5/5 restart with an unapproved permission"
ride_b install "$work/hello-bundle.oci" >/dev/null
stop_daemon
start_daemon
bundles | grep "local/hello-bundle" | grep -q "enabled" ||
    fail "5/5: an approved, enabled module must come back after a restart"

pack_oci_layout "$fixture" "$work/hungry.oci" "local/hungry-bundle" '["host_fs"]'
ride_b install "$work/hungry.oci" --no-mount
bundles | grep "local/hungry-bundle" | grep -q "disabled" ||
    fail "5/5: an unapproved module must not be running"
stop_daemon
start_daemon
bundles | grep "local/hungry-bundle" | grep -q "disabled" ||
    fail "5/5: an unapproved module started after restart"

say "all five steps passed"
