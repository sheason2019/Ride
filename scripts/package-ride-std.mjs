#!/usr/bin/env node
/**
 * Stage or package the ride-std bundle (bundle.json, *.wasm, and module ui/ assets).
 * Pure Node.js ESM using built-in modules only.
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { deflateRawSync } from "node:zlib";

const MODULE_UI_SOURCES = {
  "ride-std-persona": "crates/ride-std/ride-std-persona/ui",
  "ride-std-chat": "crates/ride-std/ui/dist/chat",
  "ride-std-workspace-ui": "crates/ride-std/ui/dist/workspace",
  "ride-std-workspace": "crates/ride-std/ui/dist/models",
};

function buildModuleUis(root) {
  const buildScript = path.join(root, "crates/ride-std/ui/build.mjs");
  if (!fs.existsSync(buildScript)) return;
  execFileSync(process.execPath, [buildScript], {
    cwd: root,
    stdio: "inherit",
  });
}

const CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c >>> 0;
  }
  return table;
})();

function crc32(buf) {
  let crc = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    crc = CRC32_TABLE[(crc ^ buf[i]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function walkFilesSorted(dir) {
  const results = [];
  function walk(current) {
    const entries = fs.readdirSync(current, { withFileTypes: true });
    for (const entry of entries) {
      const fullPath = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(fullPath);
      } else if (entry.isFile()) {
        results.push(fullPath);
      }
    }
  }
  walk(dir);
  results.sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  return results;
}

function collectUiFiles(root, manifest) {
  const files = [];
  for (const mod of manifest.modules ?? []) {
    const ui = mod.ui;
    if (!ui) continue;
    const modName = mod.name;
    const relSource =
      MODULE_UI_SOURCES[modName] ?? path.join("crates/ride-std", modName, "ui");
    const srcDir = path.resolve(root, relSource);
    let stat;
    try {
      stat = fs.statSync(srcDir);
    } catch {
      stat = null;
    }
    if (!stat || !stat.isDirectory()) {
      throw new Error(`missing ui directory for ${modName}: ${srcDir}`);
    }
    const assetsRel = String(ui.assets).replace(/^\/+|\/+$/g, "");
    const entryRel = String(ui.entry).replace(/^\/+/, "");
    let foundEntry = false;
    for (const filePath of walkFilesSorted(srcDir)) {
      const rel = path.relative(srcDir, filePath).split(path.sep).join("/");
      const arcname = `${assetsRel}/${rel}`;
      if (arcname === entryRel) {
        foundEntry = true;
      }
      files.push({ src: filePath, arcname });
    }
    if (!foundEntry) {
      throw new Error(
        `ui.entry \`${entryRel}\` for ${modName} not found under ${srcDir}`,
      );
    }
  }
  return files;
}

function writeDeterministicZip(zipPath, entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;

  // Fixed DOS timestamp: 1980-01-01 00:00:00 for deterministic archives.
  const dosTime = 0x0000;
  const dosDate = 0x0021;
  const utf8Flag = 0x0800;

  for (const { arcname, src } of entries) {
    const raw = fs.readFileSync(src);
    const compressed = deflateRawSync(raw);
    const sum = crc32(raw);
    const nameBuf = Buffer.from(arcname, "utf8");

    const localHeader = Buffer.alloc(30);
    localHeader.writeUInt32LE(0x04034b50, 0);
    localHeader.writeUInt16LE(20, 4);
    localHeader.writeUInt16LE(utf8Flag, 6);
    localHeader.writeUInt16LE(8, 8);
    localHeader.writeUInt16LE(dosTime, 10);
    localHeader.writeUInt16LE(dosDate, 12);
    localHeader.writeUInt32LE(sum, 14);
    localHeader.writeUInt32LE(compressed.length, 18);
    localHeader.writeUInt32LE(raw.length, 22);
    localHeader.writeUInt16LE(nameBuf.length, 26);
    localHeader.writeUInt16LE(0, 28);

    const centralHeader = Buffer.alloc(46);
    centralHeader.writeUInt32LE(0x02014b50, 0);
    centralHeader.writeUInt16LE((3 << 8) | 20, 4);
    centralHeader.writeUInt16LE(20, 6);
    centralHeader.writeUInt16LE(utf8Flag, 8);
    centralHeader.writeUInt16LE(8, 10);
    centralHeader.writeUInt16LE(dosTime, 12);
    centralHeader.writeUInt16LE(dosDate, 14);
    centralHeader.writeUInt32LE(sum, 16);
    centralHeader.writeUInt32LE(compressed.length, 20);
    centralHeader.writeUInt32LE(raw.length, 24);
    centralHeader.writeUInt16LE(nameBuf.length, 28);
    centralHeader.writeUInt16LE(0, 30);
    centralHeader.writeUInt16LE(0, 32);
    centralHeader.writeUInt16LE(0, 34);
    centralHeader.writeUInt16LE(0, 36);
    centralHeader.writeUInt32LE((0o100644 << 16) >>> 0, 38);
    centralHeader.writeUInt32LE(offset, 42);

    localParts.push(localHeader, nameBuf, compressed);
    centralParts.push(centralHeader, nameBuf);
    offset += localHeader.length + nameBuf.length + compressed.length;
  }

  const centralSize = centralParts.reduce((acc, buf) => acc + buf.length, 0);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralSize, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);

  const archive = Buffer.concat([...localParts, ...centralParts, eocd]);
  fs.writeFileSync(zipPath, archive);
  return archive;
}

function readManifest(root) {
  const manifestPath = path.join(root, "crates/ride-std/bundle.json");
  const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
  return { manifestPath, manifest };
}

function collectWasmEntries(wasmDir, manifest) {
  const seen = new Set();
  const entries = [];
  for (const mod of manifest.modules ?? []) {
    for (const wasm of [mod.wasm, mod.tui?.wasm]) {
      if (!wasm || seen.has(wasm)) continue;
      seen.add(wasm);
      const flat = path.join(wasmDir, path.basename(wasm));
      const direct = path.join(wasmDir, wasm);
      const src = fs.existsSync(direct) ? direct : flat;
      let stat;
      try {
        stat = fs.statSync(src);
      } catch {
        stat = null;
      }
      if (!stat || !stat.isFile()) {
        throw new Error(`missing compiled wasm artifact: ${direct}`);
      }
      entries.push({ arcname: wasm, src });
    }
  }
  return entries;
}

function stageDir(root, targetDir) {
  const { manifestPath, manifest } = readManifest(root);
  fs.mkdirSync(targetDir, { recursive: true });
  for (const { arcname, src } of collectWasmEntries(targetDir, manifest)) {
    const dest = path.join(targetDir, arcname);
    if (path.resolve(src) !== path.resolve(dest)) {
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(src, dest);
    }
  }
  fs.rmSync(path.join(targetDir, "ui"), { recursive: true, force: true });
  fs.copyFileSync(manifestPath, path.join(targetDir, "bundle.json"));
  for (const { src, arcname } of collectUiFiles(root, manifest)) {
    const dest = path.join(targetDir, arcname);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
}

function packageRelease(root, wasmDir, distDir, tag, gitSha, builtAt) {
  const { manifestPath, manifest } = readManifest(root);
  const name = manifest.name;
  const version = manifest.version;
  const protocol = manifest.protocol;
  const permissions = manifest.permissions ?? { dangerous: [] };

  fs.mkdirSync(distDir, { recursive: true });
  const assetName = `${name}-${version}.zip`;
  const zipPath = path.join(distDir, assetName);

  const wasmEntries = collectWasmEntries(wasmDir, manifest);
  const uiFiles = collectUiFiles(root, manifest);
  const entries = [
    { arcname: "bundle.json", src: manifestPath },
    ...wasmEntries,
    ...uiFiles,
  ];

  const rawZip = writeDeterministicZip(zipPath, entries);
  const sha256 = createHash("sha256").update(rawZip).digest("hex");
  const releaseManifest = {
    format: 1,
    tag,
    built_at: builtAt,
    git_sha: gitSha,
    bundles: [
      {
        name,
        version,
        protocol,
        asset: assetName,
        sha256,
        size: rawZip.length,
        permissions,
      },
    ],
  };

  fs.writeFileSync(
    path.join(distDir, "ride-release.json"),
    `${JSON.stringify(releaseManifest, null, 2)}\n`,
    "utf8",
  );
  return zipPath;
}

function main() {
  const defaultBuiltAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
  const { values } = parseArgs({
    options: {
      root: { type: "string", default: "." },
      "wasm-dir": { type: "string", default: "target/wasm32-wasip2/release" },
      "stage-only": { type: "boolean", default: false },
      "skip-ui-build": { type: "boolean", default: false },
      "dist-dir": { type: "string", default: "dist" },
      tag: { type: "string", default: "dev" },
      "git-sha": { type: "string", default: "00000000" },
      "built-at": { type: "string", default: defaultBuiltAt },
      help: { type: "boolean", short: "h", default: false },
    },
    strict: true,
    allowPositionals: false,
  });

  if (values.help) {
    process.stdout.write(
      "Usage: node scripts/package-ride-std.mjs [--root PATH] [--wasm-dir PATH] [--stage-only] [--skip-ui-build] [--dist-dir PATH] [--tag TAG] [--git-sha SHA] [--built-at ISO]\n",
    );
    return;
  }

  const root = path.resolve(values.root);
  if (!values["skip-ui-build"]) {
    buildModuleUis(root);
  }
  const wasmDir = path.resolve(root, values["wasm-dir"]);
  if (values["stage-only"]) {
    stageDir(root, wasmDir);
  } else {
    packageRelease(
      root,
      wasmDir,
      path.resolve(root, values["dist-dir"]),
      values.tag,
      String(values["git-sha"]).slice(0, 8),
      values["built-at"],
    );
  }
}

main();
