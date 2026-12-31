#!/usr/bin/env node
/**
 * Watch local ride-std UI / module.json / optional WASM sources, incrementally
 * rebuild and update per-module OCI layout directories (--no-oci-tar), and
 * hot-push affected modules to a running Ride central via `ride module install`.
 */

import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { MODULE_CONFIGS, resolveModuleTargets } from "./package-ride-std.mjs";

const ALL_UI_TARGETS = ["chat", "novel", "avatar"];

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

export function classifyChange(relPath, moduleTarget = "ride-std") {
  const rel = String(relPath ?? "").replaceAll("\\", "/");
  if (!rel || rel.includes("/dist/") || rel.includes("/target/") || rel.includes("/node_modules/")) {
    return null;
  }
  const active = new Set(resolveModuleTargets(moduleTarget));
  const keepActive = (list) => list.filter((m) => active.has(m));

  if (
    rel.startsWith("crates/ride-std/ui/src/chat/") ||
    rel.startsWith("crates/ride-std/ui/src/config/") ||
    rel.startsWith("crates/ride-std/ui/entries/chat/")
  ) {
    const mods = keepActive(["ride-std-chat"]);
    return mods.length ? { modules: mods, uiTargets: ["chat"], metaOnly: false, wasmCrates: [] } : null;
  }
  if (
    rel.startsWith("crates/ride-std/ui/src/novel/") ||
    rel.startsWith("crates/ride-std/ui/entries/novel/")
  ) {
    const mods = keepActive(["ride-std-ext-novel"]);
    return mods.length ? { modules: mods, uiTargets: ["novel"], metaOnly: false, wasmCrates: [] } : null;
  }
  if (
    rel.startsWith("crates/ride-std/ui/src/avatar/") ||
    rel.startsWith("crates/ride-std/ui/entries/avatar/")
  ) {
    const mods = keepActive(["ride-std-ext-avatar"]);
    return mods.length ? { modules: mods, uiTargets: ["avatar"], metaOnly: false, wasmCrates: [] } : null;
  }
  if (
    rel.startsWith("crates/ride-std/ui/src/") ||
    rel.startsWith("crates/ride-tauri/ui/packages/sdk/src/") ||
    rel.startsWith("crates/ride-tauri/ui/packages/ui/src/") ||
    rel.startsWith("crates/ride-tauri/ui/packages/tokens/src/")
  ) {
    const mods = keepActive(["ride-std-chat", "ride-std-ext-novel", "ride-std-ext-avatar"]);
    const uiTargets = mods.map((m) => MODULE_CONFIGS[m]?.uiTarget).filter(Boolean);
    return mods.length ? { modules: mods, uiTargets, metaOnly: false, wasmCrates: [] } : null;
  }

  const metaMatch = rel.match(
    /^crates\/(?:ride-std|ride-std-ext)\/(?:(ride-std(?:-[a-z0-9]+)+)\/)?module\.json$/,
  );
  if (metaMatch) {
    const modName = metaMatch[1] ?? (rel.startsWith("crates/ride-std-ext/") ? "ride-std-ext" : "ride-std");
    if (active.has(modName)) {
      return { modules: [modName], uiTargets: [], metaOnly: true, wasmCrates: [] };
    }
  }

  if (rel.startsWith("crates/ride-std-ext/ride-js-runtime/") && active.has("ride-std-ext-foundry")) {
    return { modules: ["ride-std-ext-foundry"], uiTargets: [], metaOnly: false, wasmCrates: ["ride-js-runtime"] };
  }

  const wasmMatch = rel.match(
    /^crates\/(?:ride-std|ride-std-ext)\/(ride-std(?:-[a-z0-9]+)+)\/(src\/|wit\/|Cargo\.toml$)/,
  );
  if (wasmMatch && active.has(wasmMatch[1])) {
    const extras = MODULE_CONFIGS[wasmMatch[1]]?.extraWasmCrates ?? [];
    return { modules: [wasmMatch[1]], uiTargets: [], metaOnly: false, wasmCrates: [wasmMatch[1], ...extras] };
  }
  return null;
}

function pushToCentral({ rideBin, layoutDir, url, home, yes, interactive }) {
  const args = ["module"];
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

function runPackage({ root, modules, wasmDir, distDir, onlyUi, skipUiBuild }) {
  const script = path.join(root, "scripts/package-ride-std.mjs");
  const args = [
    script,
    "--root",
    root,
    "--module",
    modules.join(","),
    "--wasm-dir",
    wasmDir,
    "--dist-dir",
    distDir,
    "--no-oci-tar",
  ];
  const needsUiBuild = !skipUiBuild && onlyUi.length > 0;
  if (!needsUiBuild) {
    args.push("--skip-ui-build");
  } else if (onlyUi.length < ALL_UI_TARGETS.length) {
    args.push("--only-ui", onlyUi.join(","));
  }
  execFileSync(process.execPath, args, { cwd: root, stdio: "inherit" });
}

function buildWasmCrates(root, crates) {
  if (crates.length === 0) return;
  const args = ["build", "--release", "--target", "wasm32-wasip3"];
  for (const crate of crates) {
    args.push("-p", crate);
  }
  const env = { ...process.env };
  const wasiSdk = env.WASI_SDK || env.WASI_SDK_PATH;
  if (wasiSdk) {
    env.WASI_SDK = env.WASI_SDK || wasiSdk;
    env.WASI_SDK_PATH = env.WASI_SDK_PATH || wasiSdk;
  }
  console.log(`[dev-ride-std] rebuilding wasm: ${crates.join(", ")}`);
  execFileSync("cargo", args, { cwd: root, env, stdio: "inherit" });
}

function main() {
  const { values } = parseArgs({
    options: {
      root: { type: "string", default: "." },
      module: { type: "string", default: "ride-std" },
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
      "Usage: node scripts/dev-ride-std.mjs [--root PATH] [--module <crate|ride-std|ride-std-ext|all>] [--url URL] [--home PATH] [--ride-bin PATH] [--wasm-dir PATH] [--dist-dir PATH] [--watch-wasm] [--yes] [--skip-initial]\n",
    );
    return;
  }

  const targetSpec = values.module;
  const targetModules = resolveModuleTargets(targetSpec);
  const root = path.resolve(values.root);
  const targetBase = process.env.CARGO_TARGET_DIR
    ? path.resolve(process.env.CARGO_TARGET_DIR)
    : path.join(root, "target");
  const wasmDir = values["wasm-dir"]
    ? path.resolve(root, values["wasm-dir"])
    : path.join(targetBase, "wasm32-wasip3", "release");
  const distDir = values["dist-dir"]
    ? path.resolve(root, values["dist-dir"])
    : path.join(targetBase, "ride-std-oci");
  const rideBin = findRideBin(root, values["ride-bin"]);

  if (!values["skip-initial"]) {
    const t0 = Date.now();
    const initialUi = targetModules.map((m) => MODULE_CONFIGS[m]?.uiTarget).filter(Boolean);
    runPackage({
      root,
      modules: targetModules,
      wasmDir,
      distDir,
      onlyUi: initialUi,
      skipUiBuild: initialUi.length === 0,
    });
    for (const modName of targetModules) {
      pushToCentral({
        rideBin,
        layoutDir: path.join(distDir, `${modName}.oci`),
        url: values.url,
        home: values.home,
        yes: values.yes,
        interactive: true,
      });
    }
    console.log(`[dev-ride-std] initial hot-install ready in ${Date.now() - t0}ms`);
  }

  const pendingMods = new Set();
  const pendingUi = new Set();
  const pendingWasm = new Set();
  let running = false;
  let rerunQueued = false;
  let debounceTimer = null;

  const flush = () => {
    debounceTimer = null;
    if (running) {
      rerunQueued = true;
      return;
    }
    if (pendingMods.size === 0) return;
    const modules = [...pendingMods];
    const uiTargets = [...pendingUi];
    const wasmCrates = [...pendingWasm];
    pendingMods.clear();
    pendingUi.clear();
    pendingWasm.clear();
    running = true;
    const t0 = Date.now();
    try {
      if (wasmCrates.length > 0) {
        buildWasmCrates(root, wasmCrates);
      }
      runPackage({
        root,
        modules,
        wasmDir,
        distDir,
        onlyUi: uiTargets,
        skipUiBuild: uiTargets.length === 0,
      });
      for (const modName of modules) {
        pushToCentral({
          rideBin,
          layoutDir: path.join(distDir, `${modName}.oci`),
          url: values.url,
          home: values.home,
          yes: false,
          interactive: false,
        });
      }
      console.log(`[dev-ride-std] hot-reloaded ${modules.join(", ")} in ${Date.now() - t0}ms`);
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

  const watchRoots = [
    ...targetModules.map((m) => MODULE_CONFIGS[m].manifestPath),
    ...(targetModules.some((m) => Boolean(MODULE_CONFIGS[m]?.uiTarget))
      ? [
          "crates/ride-std/ui/src",
          "crates/ride-std/ui/entries",
          "crates/ride-tauri/ui/packages/sdk/src",
          "crates/ride-tauri/ui/packages/ui/src",
          "crates/ride-tauri/ui/packages/tokens/src",
        ]
      : []),
  ];
  if (values["watch-wasm"]) {
    const groups = new Set(targetModules.map((m) => MODULE_CONFIGS[m].group));
    if (groups.has("ride-std")) watchRoots.push("crates/ride-std");
    if (groups.has("ride-std-ext")) watchRoots.push("crates/ride-std-ext");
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
      const hit = classifyChange(changed, targetSpec);
      if (!hit) return;
      if (hit.wasmCrates.length > 0 && !values["watch-wasm"]) return;
      for (const m of hit.modules) pendingMods.add(m);
      for (const u of hit.uiTargets) pendingUi.add(u);
      for (const w of hit.wasmCrates) pendingWasm.add(w);
      if (debounceTimer) clearTimeout(debounceTimer);
      debounceTimer = setTimeout(flush, 250);
    });
    watchers.push(watcher);
  }

  console.log(
    `[dev-ride-std] watching ${targetModules.join(", ")} (UI${values["watch-wasm"] ? " + wasm" : ""}) -> ${values.url || "local central"} (Ctrl+C to stop)`,
  );
  process.on("SIGINT", () => {
    for (const w of watchers) w.close();
    process.exit(0);
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
