#!/usr/bin/env node
/**
 * Watch local ride-std UI / package / optional WASM sources, incrementally
 * rebuild and update the local OCI layout directory (--no-oci-tar), and hot-push
 * the result to a running Ride daemon via `ride bundle install`.
 */

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

const ALL_UI_TARGETS = ["chat", "workspace"];

function findRideBin(root, explicit) {
  if (explicit) return explicit;
  const exe = process.platform === "win32" ? "ride.exe" : "ride";
  const targetDir = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(root, "target");
  for (const profile of ["debug", "release"]) {
    const candidate = path.join(targetDir, profile, exe);
    if (fs.existsSync(candidate)) return candidate;
  }
  return exe;
}

export function classifyChange(relPath, bundleName = "ride-std") {
  const rel = String(relPath ?? "").replaceAll("\\", "/");
  if (!rel || rel.includes("/dist/") || rel.includes("/target/") || rel.includes("/node_modules/")) {
    return null;
  }
  if (bundleName === "ride-std-ext") {
    if (
      rel.startsWith("crates/ride-std-ext/ride-std-ext-persona/ui/") ||
      rel === "crates/ride-std-ext/bundle.json"
    ) {
      return { uiTargets: [], metaOnly: true, wasmCrates: [] };
    }
    const extMatch = rel.match(
      /^crates\/ride-std-ext\/(ride-std-ext-[a-z0-9-]+)\/(src\/|wit\/|Cargo\.toml$)/,
    );
    if (extMatch) {
      return { uiTargets: [], metaOnly: false, wasmCrates: [extMatch[1]] };
    }
    return null;
  }
  if (
    rel.startsWith("crates/ride-std/ui/src/chat/") ||
    rel.startsWith("crates/ride-std/ui/entries/chat/")
  ) {
    return { uiTargets: ["chat"], metaOnly: false, wasmCrates: [] };
  }
  if (
    rel.startsWith("crates/ride-std/ui/src/workspace/") ||
    rel.startsWith("crates/ride-std/ui/entries/workspace/") ||
    rel.startsWith("crates/ride-std/ui/src/models/")
  ) {
    return { uiTargets: ["workspace"], metaOnly: false, wasmCrates: [] };
  }
  if (
    rel.startsWith("crates/ride-std/ui/src/") ||
    rel.startsWith("crates/ride-tauri/ui/packages/ui/src/") ||
    rel.startsWith("crates/ride-tauri/ui/packages/tokens/src/")
  ) {
    return { uiTargets: ALL_UI_TARGETS, metaOnly: false, wasmCrates: [] };
  }
  if (rel === "crates/ride-std/bundle.json") {
    return { uiTargets: [], metaOnly: true, wasmCrates: [] };
  }
  const wasmMatch = rel.match(/^crates\/ride-std\/(ride-std-[a-z0-9-]+)\/(src\/|wit\/|Cargo\.toml$)/);
  if (wasmMatch) {
    return { uiTargets: [], metaOnly: false, wasmCrates: [wasmMatch[1]] };
  }
  return null;
}

function pushToDaemon({ rideBin, layoutDir, url, home, yes, interactive }) {
  const args = ["bundle"];
  if (url) args.push("--url", url);
  if (home) args.push("--home", home);
  args.push("install", layoutDir);
  if (yes) args.push("--yes");
  const res = spawnSync(rideBin, args, {
    stdio: interactive ? "inherit" : ["ignore", "inherit", "inherit"],
  });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    throw new Error(`${rideBin} exited with status ${res.status}`);
  }
}

function runPackage({ root, bundle, wasmDir, distDir, onlyUi, skipUiBuild }) {
  const script = path.join(root, "scripts/package-ride-std.mjs");
  const args = [
    script,
    "--root",
    root,
    "--bundle",
    bundle,
    "--wasm-dir",
    wasmDir,
    "--dist-dir",
    distDir,
    "--no-oci-tar",
  ];
  if (skipUiBuild || bundle === "ride-std-ext") {
    args.push("--skip-ui-build");
  } else if (onlyUi.length > 0 && onlyUi.length < ALL_UI_TARGETS.length) {
    args.push("--only-ui", onlyUi.join(","));
  }
  execFileSync(process.execPath, args, { cwd: root, stdio: "inherit" });
}

function buildWasmCrates(root, crates) {
  if (crates.length === 0) return;
  const args = ["build", "--release", "--target", "wasm32-wasip2"];
  for (const crate of crates) {
    args.push("-p", crate);
  }
  console.log(`[dev-ride-std] rebuilding wasm: ${crates.join(", ")}`);
  execFileSync("cargo", args, { cwd: root, stdio: "inherit" });
}

function main() {
  const { values } = parseArgs({
    options: {
      root: { type: "string", default: "." },
      bundle: { type: "string", default: "ride-std" },
      url: { type: "string", default: "" },
      home: { type: "string", default: "" },
      "ride-bin": { type: "string", default: "" },
      "wasm-dir": { type: "string", default: "" },
      "dist-dir": { type: "string", default: "" },
      "watch-wasm": { type: "boolean", default: false },
      yes: { type: "boolean", default: false },
      "skip-initial": { type: "boolean", default: false },
      help: { type: "boolean", short: "h", default: false },
    },
    strict: true,
    allowPositionals: false,
  });

  if (values.help) {
    process.stdout.write(
      "Usage: node scripts/dev-ride-std.mjs [--root PATH] [--bundle ride-std|ride-std-ext] [--url URL] [--home PATH] [--ride-bin PATH] [--wasm-dir PATH] [--dist-dir PATH] [--watch-wasm] [--yes] [--skip-initial]\n",
    );
    return;
  }

  const bundle = values.bundle;
  if (bundle !== "ride-std" && bundle !== "ride-std-ext") {
    throw new Error(`unsupported --bundle: ${bundle} (expected ride-std or ride-std-ext)`);
  }

  const root = path.resolve(values.root);
  const targetBase = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(root, "target");
  const wasmDir = values["wasm-dir"]
    ? path.resolve(root, values["wasm-dir"])
    : path.join(targetBase, "wasm32-wasip2", "release");
  const distDir = values["dist-dir"]
    ? path.resolve(root, values["dist-dir"])
    : path.join(targetBase, "ride-std-oci");
  const rideBin = findRideBin(root, values["ride-bin"]);
  const layoutDir = path.join(distDir, `${bundle}.oci`);

  if (!values["skip-initial"]) {
    const t0 = Date.now();
    runPackage({
      root,
      bundle,
      wasmDir,
      distDir,
      onlyUi: bundle === "ride-std" ? ALL_UI_TARGETS : [],
      skipUiBuild: bundle !== "ride-std",
    });
    pushToDaemon({
      rideBin,
      layoutDir,
      url: values.url,
      home: values.home,
      yes: values.yes,
      interactive: true,
    });
    console.log(`[dev-ride-std] initial hot-install ready in ${Date.now() - t0}ms`);
  }

  const pendingUi = new Set();
  const pendingWasm = new Set();
  let pendingMeta = false;
  let running = false;
  let rerunQueued = false;
  let debounceTimer = null;

  const flush = () => {
    debounceTimer = null;
    if (running) {
      rerunQueued = true;
      return;
    }
    if (pendingUi.size === 0 && pendingWasm.size === 0 && !pendingMeta) return;
    const uiTargets = [...pendingUi];
    const wasmCrates = [...pendingWasm];
    pendingUi.clear();
    pendingWasm.clear();
    pendingMeta = false;
    running = true;
    const t0 = Date.now();
    try {
      if (wasmCrates.length > 0) {
        buildWasmCrates(root, wasmCrates);
      }
      runPackage({
        root,
        bundle,
        wasmDir,
        distDir,
        onlyUi: uiTargets,
        skipUiBuild: uiTargets.length === 0,
      });
      pushToDaemon({
        rideBin,
        layoutDir,
        url: values.url,
        home: values.home,
        yes: false,
        interactive: false,
      });
      console.log(`[dev-ride-std] hot-reloaded in ${Date.now() - t0}ms`);
    } catch (err) {
      console.error(`[dev-ride-std] reload failed: ${err instanceof Error ? err.message : String(err)}`);
    } finally {
      running = false;
      if (rerunQueued) {
        rerunQueued = false;
        setTimeout(flush, 50);
      }
    }
  };

  const watchRoots =
    bundle === "ride-std-ext"
      ? ["crates/ride-std-ext/ride-std-ext-persona/ui", "crates/ride-std-ext/bundle.json"]
      : [
          "crates/ride-std/ui/src",
          "crates/ride-std/ui/entries",
          "crates/ride-std/bundle.json",
          "crates/ride-tauri/ui/packages/ui/src",
          "crates/ride-tauri/ui/packages/tokens/src",
        ];
  if (values["watch-wasm"]) {
    watchRoots.push(bundle === "ride-std-ext" ? "crates/ride-std-ext" : "crates/ride-std");
  }

  const watchers = [];
  for (const relRoot of watchRoots) {
    const abs = path.join(root, relRoot);
    if (!fs.existsSync(abs)) continue;
    const isDir = fs.statSync(abs).isDirectory();
    const watcher = fs.watch(abs, { recursive: isDir }, (_event, filename) => {
      const changed = isDir
        ? filename
          ? path.posix.join(relRoot, String(filename).replaceAll("\\", "/"))
          : relRoot
        : relRoot;
      const hit = classifyChange(changed, bundle);
      if (!hit) return;
      if (hit.wasmCrates.length > 0 && !values["watch-wasm"]) return;
      for (const u of hit.uiTargets) pendingUi.add(u);
      for (const w of hit.wasmCrates) pendingWasm.add(w);
      if (hit.metaOnly) pendingMeta = true;
      if (debounceTimer) clearTimeout(debounceTimer);
      debounceTimer = setTimeout(flush, 250);
    });
    watchers.push(watcher);
  }

  console.log(
    `[dev-ride-std] watching UI${values["watch-wasm"] ? " + wasm" : ""} -> ${values.url || "local daemon"} (Ctrl+C to stop)`,
  );

  process.on("SIGINT", () => {
    for (const w of watchers) w.close();
    process.exit(0);
  });
}

main();
