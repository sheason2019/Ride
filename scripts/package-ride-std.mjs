#!/usr/bin/env node
/**
 * Stage or package the ride-std bundle (bundle.json, *.wasm, and module ui/ assets)
 * as zip release artifacts and/or deterministic OCI Image Layout v1.1.
 * Pure Node.js ESM using built-in modules only.
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { deflateRawSync, gzipSync } from "node:zlib";

const MODULE_UI_SOURCES = {
  "ride-std-persona": "crates/ride-std/ride-std-persona/ui",
  "ride-std-chat": "crates/ride-std/ui/dist/chat",
  "ride-std-workspace-ui": "crates/ride-std/ui/dist/workspace",
  "ride-std-workspace": "crates/ride-std/ui/dist/models",
};

const OCI_MANIFEST_MEDIA_TYPE = "application/vnd.oci.image.manifest.v1+json";
const OCI_INDEX_MEDIA_TYPE = "application/vnd.oci.image.index.v1+json";
const RIDE_BUNDLE_ARTIFACT_TYPE = "application/vnd.ride.bundle.v1";
const RIDE_BUNDLE_CONFIG_MEDIA_TYPE = "application/vnd.ride.bundle.config.v1+json";
const RIDE_WASM_MEDIA_TYPE = "application/wasm";
const RIDE_UI_LAYER_MEDIA_TYPE = "application/vnd.ride.ui.v1.tar+gzip";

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

function sha256Hex(buf) {
  return createHash("sha256").update(buf).digest("hex");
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

function collectModuleUiPackages(root, manifest) {
  const packages = [];
  const allFiles = [];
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
    const modFiles = [];
    for (const filePath of walkFilesSorted(srcDir)) {
      const rel = path.relative(srcDir, filePath).split(path.sep).join("/");
      const arcname = `${assetsRel}/${rel}`;
      if (arcname === entryRel) {
        foundEntry = true;
      }
      modFiles.push({ rel, src: filePath, data: fs.readFileSync(filePath) });
      allFiles.push({ src: filePath, arcname });
    }
    if (!foundEntry) {
      throw new Error(
        `ui.entry \`${entryRel}\` for ${modName} not found under ${srcDir}`,
      );
    }
    modFiles.sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
    packages.push({
      moduleName: modName,
      assetsPrefix: assetsRel,
      files: modFiles,
    });
  }
  return { packages, allFiles };
}

function splitUstarPath(relPath) {
  const bytes = Buffer.from(relPath, "utf8");
  if (bytes.length <= 100) {
    return { name: bytes, prefix: Buffer.alloc(0) };
  }
  const slashIdx = relPath.indexOf("/", Math.max(0, relPath.length - 101));
  if (slashIdx > 0) {
    const prefixStr = relPath.slice(0, slashIdx);
    const nameStr = relPath.slice(slashIdx + 1);
    const prefix = Buffer.from(prefixStr, "utf8");
    const name = Buffer.from(nameStr, "utf8");
    if (prefix.length <= 155 && name.length <= 100) {
      return { name, prefix };
    }
  }
  throw new Error(`tar entry path exceeds POSIX USTAR limits: ${relPath}`);
}

function buildDeterministicTar(entries) {
  const sorted = [...entries].sort((a, b) =>
    a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0,
  );
  const chunks = [];
  for (const { rel, data } of sorted) {
    const header = Buffer.alloc(512, 0);
    const { name, prefix } = splitUstarPath(rel);
    name.copy(header, 0);
    header.write("0000644\0", 100, "ascii");
    header.write("0000000\0", 108, "ascii");
    header.write("0000000\0", 116, "ascii");
    header.write(`${data.length.toString(8).padStart(11, "0")}\0`, 124, "ascii");
    header.write("00000000000\0", 136, "ascii");
    header.fill(0x20, 148, 156);
    header.write("0", 156, "ascii");
    header.write("ustar\0", 257, "ascii");
    header.write("00", 263, "ascii");
    prefix.copy(header, 345);

    let sum = 0;
    for (let i = 0; i < 512; i += 1) {
      sum += header[i];
    }
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148, "ascii");
    chunks.push(header, data);
    const rem = data.length % 512;
    if (rem !== 0) {
      chunks.push(Buffer.alloc(512 - rem, 0));
    }
  }
  chunks.push(Buffer.alloc(1024, 0));
  return Buffer.concat(chunks);
}

function buildDeterministicTarGz(entries) {
  const tarBuf = buildDeterministicTar(entries);
  const gz = gzipSync(tarBuf, { level: 9 });
  // Zero gzip MTIME[4..8] and fix OS byte[9] = 0x03 (Unix) for cross-host reproducibility.
  gz.writeUInt32LE(0, 4);
  gz[9] = 0x03;
  return gz;
}

function writeDeterministicZip(zipPath, entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;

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
  const raw = fs.readFileSync(manifestPath);
  const manifest = JSON.parse(raw.toString("utf8"));
  return { manifestPath, raw, manifest };
}

function resolveWasmSource(wasmDir, wasmRel) {
  const flat = path.join(wasmDir, path.basename(wasmRel));
  const direct = path.join(wasmDir, wasmRel);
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
  return src;
}

function collectWasmMetadata(wasmDir, manifest) {
  const byArcname = new Map();
  for (const mod of manifest.modules ?? []) {
    if (mod.wasm) {
      const arcname = mod.wasm;
      const src = resolveWasmSource(wasmDir, arcname);
      const entry = byArcname.get(arcname) ?? {
        arcname,
        src,
        role: "module-wasm",
        targets: new Set(),
        modules: [],
      };
      entry.targets.add(mod.target ?? "kernel");
      if (!entry.modules.includes(mod.name)) entry.modules.push(mod.name);
      byArcname.set(arcname, entry);
    }
    if (mod.tui?.wasm) {
      const arcname = String(mod.tui.wasm).replace(/^\/+/, "");
      const src = resolveWasmSource(wasmDir, arcname);
      const entry = byArcname.get(arcname) ?? {
        arcname,
        src,
        role: "tui-wasm",
        targets: new Set(),
        modules: [],
      };
      entry.targets.add("tui");
      if (!entry.modules.includes(mod.name)) entry.modules.push(mod.name);
      byArcname.set(arcname, entry);
    }
  }
  return [...byArcname.values()];
}

function stageDir(root, targetDir) {
  const { manifestPath, manifest } = readManifest(root);
  fs.mkdirSync(targetDir, { recursive: true });
  for (const { arcname, src } of collectWasmMetadata(targetDir, manifest)) {
    const dest = path.join(targetDir, arcname);
    if (path.resolve(src) !== path.resolve(dest)) {
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(src, dest);
    }
  }
  fs.rmSync(path.join(targetDir, "ui"), { recursive: true, force: true });
  fs.copyFileSync(manifestPath, path.join(targetDir, "bundle.json"));
  const { allFiles } = collectModuleUiPackages(root, manifest);
  for (const { src, arcname } of allFiles) {
    const dest = path.join(targetDir, arcname);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
}

function packageZipRelease(root, wasmDir, distDir, tag, gitSha, builtAt) {
  const { manifestPath, manifest } = readManifest(root);
  const name = manifest.name;
  const version = manifest.version;
  const protocol = manifest.protocol;
  const permissions = manifest.permissions ?? { dangerous: [] };

  fs.mkdirSync(distDir, { recursive: true });
  const assetName = `${name}-${version}.zip`;
  const zipPath = path.join(distDir, assetName);

  const wasmEntries = collectWasmMetadata(wasmDir, manifest);
  const { allFiles } = collectModuleUiPackages(root, manifest);
  const entries = [
    { arcname: "bundle.json", src: manifestPath },
    ...wasmEntries,
    ...allFiles,
  ];

  const rawZip = writeDeterministicZip(zipPath, entries);
  const sha256 = sha256Hex(rawZip);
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

function packageOciRelease(
  root,
  wasmDir,
  distDir,
  gitSha,
  builtAt,
  repoUrl,
  emitOciTar,
) {
  const { raw: configBytes, manifest } = readManifest(root);
  const name = manifest.name;
  const version = manifest.version;
  const protocol = manifest.protocol;
  const dangerous = [...(manifest.permissions?.dangerous ?? [])].sort();

  const layoutDir = path.join(distDir, `${name}.oci`);
  fs.rmSync(layoutDir, { recursive: true, force: true });
  const blobsDir = path.join(layoutDir, "blobs", "sha256");
  fs.mkdirSync(blobsDir, { recursive: true });

  const tarEntries = [];
  const writeBlob = (bytes) => {
    const hex = sha256Hex(bytes);
    fs.writeFileSync(path.join(blobsDir, hex), bytes);
    tarEntries.push({ rel: `blobs/sha256/${hex}`, data: bytes });
    return { digest: `sha256:${hex}`, size: bytes.length };
  };

  const configDesc = writeBlob(configBytes);
  const layers = [];

  for (const wasm of collectWasmMetadata(wasmDir, manifest)) {
    const bytes = fs.readFileSync(wasm.src);
    const desc = writeBlob(bytes);
    layers.push({
      mediaType: RIDE_WASM_MEDIA_TYPE,
      digest: desc.digest,
      size: desc.size,
      annotations: {
        "org.opencontainers.image.title": wasm.arcname,
        "dev.ride.role": wasm.role,
        "dev.ride.targets": [...wasm.targets].sort().join(","),
        "dev.ride.modules": wasm.modules.join(","),
      },
    });
  }

  const { packages } = collectModuleUiPackages(root, manifest);
  for (const pkg of packages) {
    const gzBytes = buildDeterministicTarGz(pkg.files);
    const desc = writeBlob(gzBytes);
    layers.push({
      mediaType: RIDE_UI_LAYER_MEDIA_TYPE,
      digest: desc.digest,
      size: desc.size,
      annotations: {
        "org.opencontainers.image.title": `${pkg.assetsPrefix}.tar.gz`,
        "dev.ride.role": "module-ui",
        "dev.ride.targets": "ui",
        "dev.ride.modules": pkg.moduleName,
        "dev.ride.ui.prefix": pkg.assetsPrefix,
      },
    });
  }

  const manifestAnnotations = {
    "org.opencontainers.image.title": name,
    "org.opencontainers.image.description":
      "Ride standard agent, workspace, chat, and UI/TUI extension bundle",
    "org.opencontainers.image.version": version,
    "org.opencontainers.image.created": builtAt,
    "org.opencontainers.image.revision": gitSha,
    "org.opencontainers.image.licenses": "MIT OR Apache-2.0",
    "dev.ride.bundle.name": name,
    "dev.ride.bundle.essential": String(Boolean(manifest.essential)),
    "dev.ride.protocol": protocol,
    "dev.ride.permissions.dangerous": dangerous.join(","),
    "dev.ride.modules.count": String((manifest.modules ?? []).length),
  };
  if (repoUrl) {
    manifestAnnotations["org.opencontainers.image.source"] = repoUrl;
  }

  const ociManifest = {
    schemaVersion: 2,
    mediaType: OCI_MANIFEST_MEDIA_TYPE,
    artifactType: RIDE_BUNDLE_ARTIFACT_TYPE,
    config: {
      mediaType: RIDE_BUNDLE_CONFIG_MEDIA_TYPE,
      digest: configDesc.digest,
      size: configDesc.size,
      annotations: {
        "org.opencontainers.image.title": "bundle.json",
      },
    },
    layers,
    annotations: manifestAnnotations,
  };

  const manifestBytes = Buffer.from(
    `${JSON.stringify(ociManifest, null, 2)}\n`,
    "utf8",
  );
  const manifestDesc = writeBlob(manifestBytes);

  const ociLayoutBytes = Buffer.from(
    `${JSON.stringify({ imageLayoutVersion: "1.0.0" })}\n`,
    "utf8",
  );
  fs.writeFileSync(path.join(layoutDir, "oci-layout"), ociLayoutBytes);
  tarEntries.push({ rel: "oci-layout", data: ociLayoutBytes });

  const index = {
    schemaVersion: 2,
    mediaType: OCI_INDEX_MEDIA_TYPE,
    manifests: [
      {
        mediaType: OCI_MANIFEST_MEDIA_TYPE,
        digest: manifestDesc.digest,
        size: manifestDesc.size,
        annotations: {
          "org.opencontainers.image.ref.name": version,
          "dev.ride.bundle.name": name,
          "dev.ride.protocol": protocol,
        },
      },
    ],
  };
  const indexBytes = Buffer.from(`${JSON.stringify(index, null, 2)}\n`, "utf8");
  fs.writeFileSync(path.join(layoutDir, "index.json"), indexBytes);
  tarEntries.push({ rel: "index.json", data: indexBytes });

  if (emitOciTar) {
    const tarPath = path.join(distDir, `${name}-${version}.oci.tar`);
    fs.writeFileSync(tarPath, buildDeterministicTar(tarEntries));
  }
  return { layoutDir, manifestDigest: manifestDesc.digest };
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
      format: { type: "string", default: "both" },
      "oci-tar": { type: "boolean", default: false },
      "repo-url": { type: "string", default: "" },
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
      "Usage: node scripts/package-ride-std.mjs [--root PATH] [--wasm-dir PATH] [--stage-only] [--skip-ui-build] [--dist-dir PATH] [--format zip|oci|both] [--oci-tar] [--repo-url URL] [--tag TAG] [--git-sha SHA] [--built-at ISO]\n",
    );
    return;
  }

  if (!["zip", "oci", "both"].includes(values.format)) {
    throw new Error(`unsupported --format: ${values.format}`);
  }

  const root = path.resolve(values.root);
  if (!values["skip-ui-build"]) {
    buildModuleUis(root);
  }
  const wasmDir = path.resolve(root, values["wasm-dir"]);
  if (values["stage-only"]) {
    stageDir(root, wasmDir);
    return;
  }

  const distDir = path.resolve(root, values["dist-dir"]);
  const gitSha = String(values["git-sha"]).slice(0, 8);
  if (values.format === "zip" || values.format === "both") {
    packageZipRelease(root, wasmDir, distDir, values.tag, gitSha, values["built-at"]);
  }
  if (values.format === "oci" || values.format === "both") {
    packageOciRelease(
      root,
      wasmDir,
      distDir,
      gitSha,
      values["built-at"],
      values["repo-url"],
      values["oci-tar"],
    );
  }
}

main();
