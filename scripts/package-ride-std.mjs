#!/usr/bin/env node
/**
 * Stage or package standalone ride-std / ride-std-ext modules (module.json,
 * *.wasm, and optional ui/ assets) as deterministic CNCF Wasm OCI Image Layout
 * v1.1 directories and .oci.tar.gz archives.
 * Pure Node.js ESM using built-in modules only.
 */

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { gzipSync } from "node:zlib";

export const MODULE_CONFIGS = {
  "ride-std-provider": {
    group: "ride-std",
    manifestPath: "crates/ride-std/ride-std-provider/module.json",
    description: "Ride streaming LLM provider adapter and models settings UI",
    uiTarget: "provider",
    uiSource: "crates/ride-std/ui/dist/provider",
  },
  "ride-std-agent": {
    group: "ride-std",
    manifestPath: "crates/ride-std/ride-std-agent/module.json",
    description: "Ride core agent conversation turn loop",
  },
  "ride-std-client": {
    group: "ride-std",
    manifestPath: "crates/ride-std/ride-std-client/module.json",
    description: "Ride client session projection and RPC facade",
  },
  "ride-std-chat": {
    group: "ride-std",
    manifestPath: "crates/ride-std/ride-std-chat/module.json",
    description: "Ride interactive chat UI and TUI controller",
    uiTarget: "chat",
    uiSource: "crates/ride-std/ui/dist/chat",
  },
  "ride-std": {
    group: "ride-std",
    meta: true,
    manifestPath: "crates/ride-std/module.json",
    description: "Ride standard core module collection (meta-package)",
  },
  "ride-std-ext-dispatch": {
    group: "ride-std-ext",
    manifestPath: "crates/ride-std-ext/ride-std-ext-dispatch/module.json",
    description: "Ride optional local and remote filesystem/bash/instructions tool dispatcher and machines UI",
    uiTarget: "dispatch",
    uiSource: "crates/ride-std/ui/dist/dispatch",
  },
  "ride-std-ext-subagents": {
    group: "ride-std-ext",
    manifestPath: "crates/ride-std-ext/ride-std-ext-subagents/module.json",
    description: "Ride optional subagent delegation module",
  },
  "ride-std-ext-persona": {
    group: "ride-std-ext",
    manifestPath: "crates/ride-std-ext/ride-std-ext-persona/module.json",
    description: "Ride optional persona & memory tree module",
  },
  "ride-std-ext-sources": {
    group: "ride-std-ext",
    manifestPath: "crates/ride-std-ext/ride-std-ext-sources/module.json",
    description: "Ride optional external context sources module",
  },
  "ride-std-ext-time": {
    group: "ride-std-ext",
    manifestPath: "crates/ride-std-ext/ride-std-ext-time/module.json",
    description: "Ride optional timestamp annotation aspect module",
  },
  "ride-std-ext-publish": {
    group: "ride-std-ext",
    manifestPath: "crates/ride-std-ext/ride-std-ext-publish/module.json",
    description: "Ride optional in-session bundle build and install module",
  },
  "ride-std-ext": {
    group: "ride-std-ext",
    meta: true,
    manifestPath: "crates/ride-std-ext/module.json",
    description: "Ride optional extension module collection (meta-package)",
  },
};

export const GROUP_MODULES = {
  "ride-std": Object.keys(MODULE_CONFIGS).filter((k) => MODULE_CONFIGS[k].group === "ride-std"),
  "ride-std-ext": Object.keys(MODULE_CONFIGS).filter((k) => MODULE_CONFIGS[k].group === "ride-std-ext"),
  all: Object.keys(MODULE_CONFIGS),
};

const OCI_MANIFEST_MEDIA_TYPE = "application/vnd.oci.image.manifest.v1+json";
const OCI_INDEX_MEDIA_TYPE = "application/vnd.oci.image.index.v1+json";
const WASM_CONFIG_MEDIA_TYPE = "application/vnd.wasm.config.v0+json";
const RIDE_WASM_MEDIA_TYPE = "application/wasm";
const RIDE_MODULE_METADATA_MEDIA_TYPE = "application/vnd.ride.module.v1+json";
const RIDE_ASSETS_LAYER_MEDIA_TYPE = "application/vnd.ride.assets.v1.tar+gzip";

export function resolveModuleTargets(spec) {
  const parts = String(spec ?? "ride-std")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  const resolved = [];
  for (const part of parts) {
    if (GROUP_MODULES[part]) {
      for (const name of GROUP_MODULES[part]) {
        if (!resolved.includes(name)) resolved.push(name);
      }
    } else if (MODULE_CONFIGS[part]) {
      if (!resolved.includes(part)) resolved.push(part);
    } else {
      throw new Error(
        `unsupported --bundle target: ${part} (expected all, ride-std, ride-std-ext, or a module crate name)`,
      );
    }
  }
  return resolved;
}

function buildModuleUis(root, targets) {
  const buildScript = path.join(root, "crates/ride-std/ui/build.mjs");
  if (!fs.existsSync(buildScript) || targets.length === 0) return;
  const args = [buildScript];
  if (targets.length < 3) {
    args.push("--only", targets.join(","));
  }
  execFileSync(process.execPath, args, {
    cwd: root,
    stdio: "inherit",
  });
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

function collectAssets(root, modName, manifest, modCfg, allowMissingAssets = false) {
  if (!manifest.assets) return null;
  const relSource = modCfg.uiSource ?? path.join(path.dirname(modCfg.manifestPath), "ui");
  const srcDir = path.resolve(root, relSource);
  let stat;
  try {
    stat = fs.statSync(srcDir);
  } catch {
    stat = null;
  }
  if (!stat || !stat.isDirectory()) {
    if (allowMissingAssets) return null;
    throw new Error(`missing assets directory for ${modName}: ${srcDir}`);
  }
  const assetsPrefix = String(manifest.assets).replace(/^\/+|\/+$/g, "");
  const files = [];
  for (const filePath of walkFilesSorted(srcDir)) {
    const rel = path.relative(srcDir, filePath).split(path.sep).join("/");
    files.push({ rel, src: filePath, arcname: `${assetsPrefix}/${rel}`, data: fs.readFileSync(filePath) });
  }
  files.sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
  return { assetsPrefix, files };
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
  const sorted = [...entries].sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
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
  gz.writeUInt32LE(0, 4);
  gz[9] = 0x03;
  return gz;
}

function readManifest(root, modCfg) {
  const manifestPath = path.join(root, modCfg.manifestPath);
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

function stageModule(root, wasmDir, modName, modCfg, allowMissingAssets = false) {
  const { manifestPath, manifest } = readManifest(root, modCfg);
  const targetDir = path.join(wasmDir, "staged", modName);
  fs.rmSync(targetDir, { recursive: true, force: true });
  fs.mkdirSync(targetDir, { recursive: true });
  if (manifest.wasm) {
    const src = resolveWasmSource(wasmDir, manifest.wasm);
    const dest = path.join(targetDir, manifest.wasm);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
  fs.copyFileSync(manifestPath, path.join(targetDir, "module.json"));
  const assets = collectAssets(root, modName, manifest, modCfg, allowMissingAssets);
  if (assets) {
    for (const { src, arcname } of assets.files) {
      const dest = path.join(targetDir, arcname);
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.copyFileSync(src, dest);
    }
  }
}

function normalizeTag(rawTag, fallbackVersion, modName) {
  const trimmed = String(rawTag ?? "").trim();
  if (!trimmed || trimmed === "dev") return fallbackVersion;
  const prefix = `${modName}-v`;
  return trimmed.startsWith(prefix) ? trimmed.slice(prefix.length) : trimmed;
}

function packageOciRelease(
  root,
  wasmDir,
  distDir,
  gitSha,
  builtAt,
  repoUrl,
  emitOciTar,
  rawTag,
  modName,
  modCfg,
  writeMetadata = true,
) {
  const { raw: moduleMetadataBytes, manifest } = readManifest(root, modCfg);
  const id = manifest.id;
  const version = manifest.version;
  const refName = normalizeTag(rawTag, version, modName);
  const protocol = manifest.protocol;
  const dangerous = [...new Set(manifest.permissions?.dangerous ?? [])].sort();

  const layoutDir = path.join(distDir, `${modName}.oci`);
  fs.rmSync(layoutDir, { recursive: true, force: true });
  const blobsDir = path.join(layoutDir, "blobs", "sha256");
  fs.mkdirSync(blobsDir, { recursive: true });

  const tarEntries = [];
  const seenBlobRels = new Set();
  const writeBlob = (bytes) => {
    const hex = sha256Hex(bytes);
    const rel = `blobs/sha256/${hex}`;
    fs.writeFileSync(path.join(blobsDir, hex), bytes);
    if (!seenBlobRels.has(rel)) {
      seenBlobRels.add(rel);
      tarEntries.push({ rel, data: bytes });
    }
    return { digest: `sha256:${hex}`, size: bytes.length };
  };

  const layers = [];
  const wasmLayerDigests = [];

  if (manifest.wasm) {
    const wasmSrc = resolveWasmSource(wasmDir, manifest.wasm);
    const wasmDesc = writeBlob(fs.readFileSync(wasmSrc));
    wasmLayerDigests.push(wasmDesc.digest);
    layers.push({
      mediaType: RIDE_WASM_MEDIA_TYPE,
      digest: wasmDesc.digest,
      size: wasmDesc.size,
      annotations: {
        "org.opencontainers.image.title": manifest.wasm,
      },
    });
  }

  const metaDesc = writeBlob(moduleMetadataBytes);
  layers.push({
    mediaType: RIDE_MODULE_METADATA_MEDIA_TYPE,
    digest: metaDesc.digest,
    size: metaDesc.size,
    annotations: {
      "org.opencontainers.image.title": "module.json",
    },
  });

  const assets = collectAssets(root, modName, manifest, modCfg);
  if (assets) {
    const gzBytes = buildDeterministicTarGz(assets.files);
    const assetsDesc = writeBlob(gzBytes);
    layers.push({
      mediaType: RIDE_ASSETS_LAYER_MEDIA_TYPE,
      digest: assetsDesc.digest,
      size: assetsDesc.size,
      annotations: {
        "org.opencontainers.image.title": "assets.tar.gz",
        "dev.ride.assets.prefix": assets.assetsPrefix,
      },
    });
  }

  const wasmConfig = {
    created: builtAt,
    architecture: "wasm",
    os: "wasip2",
    layerDigests: wasmLayerDigests,
  };
  const configDesc = writeBlob(Buffer.from(`${JSON.stringify(wasmConfig, null, 2)}\n`, "utf8"));

  const manifestAnnotations = {
    "org.opencontainers.image.title": id,
    "org.opencontainers.image.description": modCfg.description,
    "org.opencontainers.image.version": version,
    "org.opencontainers.image.created": builtAt,
    "org.opencontainers.image.revision": gitSha,
    "org.opencontainers.image.licenses": "MIT OR Apache-2.0",
    "dev.ride.module.id": id,
    "dev.ride.module.essential": String(Boolean(manifest.essential)),
    "dev.ride.protocol": protocol,
    "dev.ride.permissions.dangerous": dangerous.join(","),
  };
  if (repoUrl) {
    manifestAnnotations["org.opencontainers.image.source"] = repoUrl;
  }

  const ociManifest = {
    schemaVersion: 2,
    mediaType: OCI_MANIFEST_MEDIA_TYPE,
    artifactType: WASM_CONFIG_MEDIA_TYPE,
    config: {
      mediaType: WASM_CONFIG_MEDIA_TYPE,
      digest: configDesc.digest,
      size: configDesc.size,
    },
    layers,
    annotations: manifestAnnotations,
  };

  const manifestBytes = Buffer.from(`${JSON.stringify(ociManifest, null, 2)}\n`, "utf8");
  const manifestDesc = writeBlob(manifestBytes);

  const ociLayoutBytes = Buffer.from(`${JSON.stringify({ imageLayoutVersion: "1.0.0" })}\n`, "utf8");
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
        platform: {
          architecture: "wasm",
          os: "wasip2",
        },
        annotations: {
          "org.opencontainers.image.ref.name": refName,
          "dev.ride.module.id": id,
          "dev.ride.protocol": protocol,
        },
      },
    ],
  };
  const indexBytes = Buffer.from(`${JSON.stringify(index, null, 2)}\n`, "utf8");
  fs.writeFileSync(path.join(layoutDir, "index.json"), indexBytes);
  tarEntries.push({ rel: "index.json", data: indexBytes });

  let tarPath = null;
  if (emitOciTar) {
    tarPath = path.join(distDir, `${modName}-${refName}.oci.tar.gz`);
    fs.writeFileSync(tarPath, buildDeterministicTarGz(tarEntries));
  }
  const metadata = {
    name: modName,
    id,
    version,
    protocol,
    refName,
    manifestDigest: manifestDesc.digest,
    layoutDir,
    tarPath,
  };
  if (writeMetadata) {
    fs.writeFileSync(
      path.join(distDir, `${modName}-metadata.json`),
      `${JSON.stringify(metadata, null, 2)}\n`,
      "utf8",
    );
  }
  return metadata;
}

function assertDeterministicOutputs(firstDir, secondDir) {
  const firstFiles = walkFilesSorted(firstDir);
  const secondFiles = walkFilesSorted(secondDir);
  const relFirst = firstFiles.map((f) => path.relative(firstDir, f));
  const relSecond = secondFiles.map((f) => path.relative(secondDir, f));
  if (JSON.stringify(relFirst) !== JSON.stringify(relSecond)) {
    throw new Error(`determinism check failed: file lists differ (${relFirst.length} vs ${relSecond.length})`);
  }
  for (let i = 0; i < firstFiles.length; i += 1) {
    const h1 = sha256Hex(fs.readFileSync(firstFiles[i]));
    const h2 = sha256Hex(fs.readFileSync(secondFiles[i]));
    if (h1 !== h2) {
      throw new Error(`determinism check failed for ${relFirst[i]}: ${h1} !== ${h2}`);
    }
  }
}

function main() {
  const defaultBuiltAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
  const { values } = parseArgs({
    options: {
      root: { type: "string", default: "." },
      bundle: { type: "string", default: "ride-std" },
      "wasm-dir": { type: "string", default: "target/wasm32-wasip2/release" },
      "stage-only": { type: "boolean", default: false },
      "skip-ui-build": { type: "boolean", default: false },
      "dist-dir": { type: "string", default: "dist" },
      format: { type: "string", default: "oci" },
      "oci-tar": { type: "boolean", default: true },
      "no-oci-tar": { type: "boolean", default: false },
      "only-ui": { type: "string", default: "" },
      "verify-determinism": { type: "boolean", default: false },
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
      "Usage: node scripts/package-ride-std.mjs [--root PATH] [--bundle <crate|ride-std|ride-std-ext|all>] [--wasm-dir PATH] [--stage-only] [--skip-ui-build] [--only-ui TARGETS] [--dist-dir PATH] [--format oci] [--oci-tar] [--no-oci-tar] [--verify-determinism] [--repo-url URL] [--tag TAG] [--git-sha SHA] [--built-at ISO]\n",
    );
    return;
  }

  if (values.format !== "oci") {
    throw new Error(`unsupported --format: ${values.format} (only \`oci\` is supported)`);
  }

  const moduleNames = resolveModuleTargets(values.bundle);
  const root = path.resolve(values.root);

  if (!values["skip-ui-build"]) {
    const explicitUi = String(values["only-ui"] ?? "")
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const uiTargets =
      explicitUi.length > 0
        ? explicitUi
        : moduleNames.map((n) => MODULE_CONFIGS[n].uiTarget).filter(Boolean);
    buildModuleUis(root, uiTargets);
  }

  const wasmDir = path.resolve(root, values["wasm-dir"]);
  if (values["stage-only"]) {
    for (const modName of moduleNames) {
      stageModule(root, wasmDir, modName, MODULE_CONFIGS[modName], values["skip-ui-build"]);
    }
    return;
  }

  const distDir = path.resolve(root, values["dist-dir"]);
  const gitSha = String(values["git-sha"]).slice(0, 8);
  const emitOciTar = values["oci-tar"] && !values["no-oci-tar"];
  for (const modName of moduleNames) {
    const modCfg = MODULE_CONFIGS[modName];
    const first = packageOciRelease(
      root,
      wasmDir,
      distDir,
      gitSha,
      values["built-at"],
      values["repo-url"],
      emitOciTar,
      values.tag,
      modName,
      modCfg,
      true,
    );
    if (values["verify-determinism"]) {
      const verifyDir = path.join(distDir, ".determinism-check");
      fs.rmSync(verifyDir, { recursive: true, force: true });
      try {
        const second = packageOciRelease(
          root,
          wasmDir,
          verifyDir,
          gitSha,
          values["built-at"],
          values["repo-url"],
          emitOciTar,
          values.tag,
          modName,
          modCfg,
          true,
        );
        assertDeterministicOutputs(first.layoutDir, second.layoutDir);
        if (first.tarPath && second.tarPath) {
          const h1 = sha256Hex(fs.readFileSync(first.tarPath));
          const h2 = sha256Hex(fs.readFileSync(second.tarPath));
          if (h1 !== h2) {
            throw new Error(`determinism check failed for oci.tar.gz: ${h1} !== ${h2}`);
          }
        }
        process.stdout.write(`determinism verified (${modName}): ${first.refName} (${first.manifestDigest})\n`);
      } finally {
        fs.rmSync(verifyDir, { recursive: true, force: true });
      }
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
