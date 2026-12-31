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
    displayName: "Ride Provider",
    category: "core",
    tags: ["core", "llm", "provider"],
    manifestPath: "crates/ride-std/ride-std-provider/module.json",
    description: "Ride streaming LLM provider adapter",
  },
  "ride-std-agent": {
    group: "ride-std",
    displayName: "Ride Agent",
    category: "core",
    tags: ["core", "agent", "loop"],
    manifestPath: "crates/ride-std/ride-std-agent/module.json",
    description: "Ride core agent conversation turn loop",
  },
  "ride-std-peer": {
    group: "ride-std",
    displayName: "Ride Peer",
    category: "core",
    tags: ["core", "peer", "session"],
    manifestPath: "crates/ride-std/ride-std-peer/module.json",
    description: "Ride peer session projection and RPC facade",
  },
  "ride-std-chat": {
    group: "ride-std",
    displayName: "Ride Chat",
    category: "core",
    tags: ["core", "chat", "ui", "tui"],
    manifestPath: "crates/ride-std/ride-std-chat/module.json",
    description: "Ride interactive chat UI and TUI controller",
    uiTarget: "chat",
    uiSource: "crates/ride-std/ui/dist/chat",
  },
  "ride-std": {
    group: "ride-std",
    displayName: "Ride Standard Suite",
    category: "collections",
    tags: ["collection", "core", "recommended"],
    meta: true,
    manifestPath: "crates/ride-std/module.json",
    description: "Ride standard core module collection (meta-package)",
  },
  "ride-std-ext-dispatch": {
    group: "ride-std-ext",
    displayName: "Local Tools Dispatch",
    category: "extensions",
    tags: ["extension", "tools", "fs", "exec"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-dispatch/module.json",
    description: "Ride optional local and remote filesystem/bash/instructions tool dispatcher",
  },
  "ride-std-ext-subagents": {
    group: "ride-std-ext",
    displayName: "Subagents",
    category: "extensions",
    tags: ["extension", "subagents", "delegation"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-subagents/module.json",
    description: "Ride optional subagent delegation module",
  },
  "ride-std-ext-mcp": {
    group: "ride-std-ext",
    displayName: "MCP Bridge",
    category: "extensions",
    tags: ["extension", "mcp", "tools"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-mcp/module.json",
    description: "Ride optional Model Context Protocol and bidirectional inbox module",
  },
  "ride-std-ext-time": {
    group: "ride-std-ext",
    displayName: "Timestamp Aspect",
    category: "extensions",
    tags: ["extension", "time", "aspect"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-time/module.json",
    description: "Ride optional timestamp annotation aspect module",
  },
  "ride-std-ext-novel": {
    group: "ride-std-ext",
    displayName: "Dynamic Novel",
    category: "extensions",
    tags: ["extension", "miniapp", "novel", "interactive"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-novel/module.json",
    description: "Dynamic novel co-creation tools, hidden save agents, and converged reader MiniApp",
    uiTarget: "novel",
    uiSource: "crates/ride-std/ui/dist/novel",
  },
  "ride-std-ext-avatar": {
    group: "ride-std-ext",
    displayName: "3D AI Avatar",
    category: "extensions",
    tags: ["extension", "miniapp", "avatar", "vrm", "3d", "duplex"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-avatar/module.json",
    description: "MiniCPM-o 5.5 full-duplex 3D VRM AI Avatar director and parameterized hybrid motion lab",
    uiTarget: "avatar",
    uiSource: "crates/ride-std/ui/dist/avatar",
  },
  "ride-std-ext-foundry": {
    group: "ride-std-ext",
    displayName: "Module Foundry",
    category: "extensions",
    tags: ["extension", "foundry", "module", "devtools"],
    manifestPath: "crates/ride-std-ext/ride-std-ext-foundry/module.json",
    description: "Zero-dispatch JS module authoring workspace using the bundled ride_js_runtime.wasm",
    extraWasmCrates: ["ride-js-runtime"],
    wasmAssets: [{ wasm: "ride_js_runtime.wasm", rel: "ride_js_runtime.wasm" }],
  },
  "ride-std-ext": {
    group: "ride-std-ext",
    displayName: "Ride Extensions Suite",
    category: "collections",
    tags: ["collection", "extensions"],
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
const OCI_EMPTY_CONFIG_MEDIA_TYPE = "application/vnd.oci.empty.v1+json";
const WASM_CONFIG_MEDIA_TYPE = "application/vnd.wasm.config.v0+json";
const RIDE_WASM_MEDIA_TYPE = "application/wasm";
const RIDE_MODULE_METADATA_MEDIA_TYPE = "application/vnd.ride.module.v1+json";
const RIDE_LICENSE_MEDIA_TYPE = "application/vnd.ride.license.v1+json";
const RIDE_ASSETS_LAYER_MEDIA_TYPE = "application/vnd.ride.assets.v1.tar+gzip";
const RIDE_CANDIDATE_MEDIA_TYPE = "application/vnd.ride.candidate.v1+json";
const CANDIDATE_CATALOG_NAME = "ride-candidates";
const CANDIDATE_SCHEMA_VERSION = 1;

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
        `unsupported --module target: ${part} (expected all, ride-std, ride-std-ext, or a module crate name)`,
      );
    }
  }
  return resolved;
}

function buildModuleUis(root, targets) {
  const buildScript = path.join(root, "crates/ride-std/ui/build.mjs");
  if (!fs.existsSync(buildScript) || targets.length === 0) return;
  const args = [buildScript, "--only", targets.join(",")];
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

function collectAssets(root, wasmDir, modName, manifest, modCfg, allowMissingAssets = false) {
  if (!manifest.assets) return null;
  const assetsPrefix = String(manifest.assets).replace(/^\/+|\/+$/g, "");
  if (Array.isArray(modCfg.wasmAssets) && modCfg.wasmAssets.length > 0) {
    const files = [];
    for (const item of modCfg.wasmAssets) {
      let src;
      try {
        src = resolveWasmSource(wasmDir, item.wasm);
      } catch (err) {
        if (allowMissingAssets) return null;
        throw err;
      }
      const rel = item.rel.split(path.sep).join("/");
      files.push({ rel, src, arcname: `${assetsPrefix}/${rel}`, data: fs.readFileSync(src) });
    }
    files.sort((a, b) => (a.rel < b.rel ? -1 : a.rel > b.rel ? 1 : 0));
    return { assetsPrefix, files };
  }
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

function findExternalRef(val) {
  if (Array.isArray(val)) {
    for (const item of val) {
      const hit = findExternalRef(item);
      if (hit) return hit;
    }
    return null;
  }
  if (val && typeof val === "object") {
    if (typeof val.$ref === "string" && !val.$ref.startsWith("#/")) {
      return val.$ref;
    }
    for (const v of Object.values(val)) {
      const hit = findExternalRef(v);
      if (hit) return hit;
    }
  }
  return null;
}

function unescapePointer(seg) {
  return seg.replace(/~1/g, "/").replace(/~0/g, "~");
}

function escapePointer(seg) {
  return seg.replace(/~/g, "~0").replace(/\//g, "~1");
}

function resolveJsonPointer(doc, pointer) {
  if (!pointer.startsWith("#/")) {
    throw new Error(`JSON pointer must start with #/: ${pointer}`);
  }
  const stripped = pointer.slice(2);
  let cur;
  let rest;
  if (stripped.startsWith("asyncapi/")) {
    cur = doc.asyncapi;
    rest = stripped.slice("asyncapi/".length);
  } else if (stripped === "asyncapi") {
    return doc.asyncapi;
  } else if (stripped.startsWith("channels/") || stripped.startsWith("components/")) {
    cur = doc.asyncapi ?? doc;
    rest = stripped;
  } else {
    cur = doc;
    rest = stripped;
  }
  for (const rawSeg of rest.split("/")) {
    const seg = unescapePointer(rawSeg);
    if (!cur || typeof cur !== "object" || !(seg in cur)) {
      throw new Error(`JSON pointer not found: ${pointer} (missing ${seg})`);
    }
    cur = cur[seg];
  }
  return cur;
}

function extractSchemaName(pointer) {
  let rest = null;
  if (pointer.startsWith("#/asyncapi/components/schemas/")) {
    rest = pointer.slice("#/asyncapi/components/schemas/".length);
  } else if (pointer.startsWith("#/components/schemas/")) {
    rest = pointer.slice("#/components/schemas/".length);
  }
  if (!rest || rest.includes("/")) return null;
  return unescapePointer(rest);
}

function stableStringify(val) {
  if (Array.isArray(val)) return `[${val.map(stableStringify).join(",")}]`;
  if (val && typeof val === "object") {
    const keys = Object.keys(val).sort();
    return `{${keys.map((k) => `${JSON.stringify(k)}:${stableStringify(val[k])}`).join(",")}}`;
  }
  return JSON.stringify(val);
}

function singleRefString(val) {
  if (!val || typeof val !== "object" || Array.isArray(val)) return null;
  const keys = Object.keys(val);
  return keys.length === 1 && typeof val.$ref === "string" ? val.$ref : null;
}

function bundleLocalManifest(manifestPath) {
  const rootFile = fs.realpathSync(manifestPath);
  const rawBuf = fs.readFileSync(rootFile);
  const rootVal = JSON.parse(rawBuf.toString("utf8"));
  if (!rootVal.asyncapi || !findExternalRef(rootVal.asyncapi)) {
    return { manifestPath, raw: rawBuf, manifest: rootVal };
  }

  const docs = new Map([[rootFile, rootVal]]);
  const loadDoc = (filePath) => {
    const canon = fs.realpathSync(filePath);
    if (!docs.has(canon)) {
      docs.set(canon, JSON.parse(fs.readFileSync(canon, "utf8")));
    }
    return { docId: canon, doc: docs.get(canon) };
  };
  const resolveTarget = (curDoc, rawRef) => {
    const hashIdx = rawRef.indexOf("#");
    const docPart = hashIdx >= 0 ? rawRef.slice(0, hashIdx) : rawRef;
    const fragPart = hashIdx >= 0 ? rawRef.slice(hashIdx) : "";
    if (!docPart) return { docId: curDoc, pointer: fragPart };
    if (docPart.includes("://") || path.isAbsolute(docPart)) {
      throw new Error(`package-ride-std.mjs only bundles local relative $ref, got: ${rawRef}`);
    }
    const resolved = fs.realpathSync(path.resolve(path.dirname(curDoc), docPart));
    return { docId: resolved, pointer: fragPart };
  };

  const aliasMap = new Map();
  const importedMap = new Map();
  const localInlineSchemas = new Map();
  const finalSchemas = new Map();
  const aliasKey = (docId, name) => `${docId}\0${name}`;

  const followChain = (startDoc, startPtr) => {
    let curDoc = startDoc;
    let curPtr = startPtr;
    const seen = new Set();
    while (true) {
      const schemaName = extractSchemaName(curPtr);
      if (!schemaName) {
        throw new Error(`expected schema pointer in ${curDoc}, got ${curPtr}`);
      }
      const k = aliasKey(curDoc, schemaName);
      if (seen.has(k)) {
        throw new Error(`cyclic schema $ref chain involving ${schemaName}`);
      }
      seen.add(k);
      const { doc } = loadDoc(curDoc);
      const target = resolveJsonPointer(doc, curPtr);
      const nextRef = singleRefString(target);
      if (!nextRef) return { docId: curDoc, name: schemaName };
      const next = resolveTarget(curDoc, nextRef);
      curDoc = next.docId;
      curPtr = next.pointer;
    }
  };

  const rewriteRef = (rawRef, curDoc) => {
    if (curDoc === rootFile && (rawRef.startsWith("#/channels/") || rawRef.startsWith("#/components/"))) {
      return { $ref: rawRef };
    }
    const { docId, pointer } = resolveTarget(curDoc, rawRef);
    if (docId === rootFile && (pointer.startsWith("#/channels/") || pointer.startsWith("#/components/messages/"))) {
      return { $ref: pointer };
    }
    const canon = followChain(docId, pointer);
    if (canon.docId === rootFile) {
      return { $ref: `#/components/schemas/${canon.name}` };
    }
    const k = aliasKey(canon.docId, canon.name);
    const rootName = importedMap.get(k) ?? aliasMap.get(k) ?? canon.name;
    importSchemaAs(canon.docId, canon.name, rootName);
    return { $ref: `#/components/schemas/${rootName}` };
  };

  const rewriteValue = (val, curDoc) => {
    if (Array.isArray(val)) return val.map((item) => rewriteValue(item, curDoc));
    if (val && typeof val === "object") {
      if (typeof val.$ref === "string") {
        if (Object.keys(val).length === 1) return rewriteRef(val.$ref, curDoc);
        const out = {};
        for (const [k, v] of Object.entries(val)) {
          out[k] = k === "$ref" ? rewriteRef(v, curDoc).$ref : rewriteValue(v, curDoc);
        }
        return out;
      }
      const out = {};
      for (const [k, v] of Object.entries(val)) out[k] = rewriteValue(v, curDoc);
      return out;
    }
    return val;
  };

  const importSchemaAs = (docId, schemaName, rootName) => {
    const k = aliasKey(docId, schemaName);
    if (importedMap.has(k)) return;
    const { doc } = loadDoc(docId);
    const rawSchema = structuredClone(
      resolveJsonPointer(doc, `#/components/schemas/${escapePointer(schemaName)}`),
    );
    importedMap.set(k, rootName);
    const rewritten = rewriteValue(rawSchema, docId);
    if (localInlineSchemas.has(rootName) && stableStringify(localInlineSchemas.get(rootName)) !== stableStringify(rewritten)) {
      throw new Error(`schema name collision on ${rootName} imported from ${docId}`);
    }
    if (finalSchemas.has(rootName) && stableStringify(finalSchemas.get(rootName)) !== stableStringify(rewritten)) {
      throw new Error(`schema name collision on ${rootName} imported from ${docId}`);
    }
    finalSchemas.set(rootName, rewritten);
  };

  const expandMessage = (msgVal, curDoc) => {
    if (!msgVal || typeof msgVal !== "object" || Array.isArray(msgVal)) return msgVal;
    const msgObj = { ...msgVal };
    if (typeof msgObj.$ref !== "string") return rewriteValue(msgObj, curDoc);
    if (msgObj.$ref.startsWith("#") && curDoc === rootFile) return msgObj;
    const r = msgObj.$ref;
    delete msgObj.$ref;
    const { docId, pointer } = resolveTarget(curDoc, r);
    const { doc } = loadDoc(docId);
    const target = resolveJsonPointer(doc, pointer);
    const expanded = { ...expandMessage(structuredClone(target), docId) };
    for (const [k, v] of Object.entries(msgObj)) expanded[k] = rewriteValue(v, curDoc);
    return expanded;
  };

  const expandChannel = (chVal) => {
    if (!chVal || typeof chVal !== "object" || Array.isArray(chVal)) return chVal;
    const chObj = { ...chVal };
    let baseDoc = rootFile;
    let merged = {};
    if (typeof chObj.$ref === "string") {
      const r = chObj.$ref;
      delete chObj.$ref;
      const { docId, pointer } = resolveTarget(rootFile, r);
      const { doc } = loadDoc(docId);
      const target = structuredClone(resolveJsonPointer(doc, pointer));
      delete target["x-default-permissions"];
      delete target["x-allow-list"];
      baseDoc = docId;
      merged = target;
    }
    if (merged.messages && typeof merged.messages === "object") {
      const newMsgs = {};
      for (const [mk, mv] of Object.entries(merged.messages)) {
        newMsgs[mk] = expandMessage(mv, baseDoc);
      }
      merged.messages = newMsgs;
    }
    for (const [k, v] of Object.entries(chObj)) {
      if (k === "messages" && v && typeof v === "object") {
        merged.messages = merged.messages ?? {};
        for (const [mk, mv] of Object.entries(v)) {
          merged.messages[mk] = expandMessage(mv, rootFile);
        }
      } else {
        merged[k] = rewriteValue(v, rootFile);
      }
    }
    return merged;
  };

  const origSchemas = rootVal.asyncapi.components?.schemas ?? {};
  const aliasTargets = [];
  for (const [localName, val] of Object.entries(origSchemas)) {
    const extRef = singleRefString(val);
    if (extRef && !extRef.startsWith("#")) {
      const target = resolveTarget(rootFile, extRef);
      const canon = followChain(target.docId, target.pointer);
      aliasMap.set(aliasKey(canon.docId, canon.name), localName);
      aliasTargets.push([localName, canon.docId, canon.name]);
    } else {
      localInlineSchemas.set(localName, val);
    }
  }

  const outAsync = { ...rootVal.asyncapi };
  if (outAsync.channels) {
    outAsync.channels = Object.fromEntries(
      Object.entries(outAsync.channels).map(([k, v]) => [k, expandChannel(v)]),
    );
  }
  if (outAsync.operations) {
    outAsync.operations = Object.fromEntries(
      Object.entries(outAsync.operations).map(([k, v]) => [k, rewriteValue(v, rootFile)]),
    );
  }
  const outComponents = { ...(outAsync.components ?? {}) };
  if (outComponents.messages) {
    outComponents.messages = Object.fromEntries(
      Object.entries(outComponents.messages).map(([k, v]) => [k, expandMessage(v, rootFile)]),
    );
  }
  for (const [localName, docId, name] of aliasTargets) {
    importSchemaAs(docId, name, localName);
  }
  for (const [localName, val] of localInlineSchemas.entries()) {
    finalSchemas.set(localName, rewriteValue(val, rootFile));
  }
  if (finalSchemas.size === 0) {
    delete outComponents.schemas;
  } else {
    outComponents.schemas = Object.fromEntries(
      [...finalSchemas.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)),
    );
  }
  if (Object.keys(outComponents).length === 0) {
    delete outAsync.components;
  } else {
    outAsync.components = outComponents;
  }
  rootVal.asyncapi = outAsync;
  const leftover = findExternalRef(rootVal.asyncapi);
  if (leftover) {
    throw new Error(`external $ref remains after bundling: ${leftover}`);
  }
  return {
    manifestPath,
    raw: Buffer.from(`${JSON.stringify(rootVal, null, 2)}\n`, "utf8"),
    manifest: rootVal,
  };
}

export function readManifest(root, modCfg) {
  const manifestPath = path.join(root, modCfg.manifestPath);
  return bundleLocalManifest(manifestPath);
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

function readOptionalLicenseFile(root, modCfg) {
  const licensePath = path.join(path.dirname(path.join(root, modCfg.manifestPath)), "license.json");
  if (!fs.existsSync(licensePath)) return null;
  const bytes = fs.readFileSync(licensePath);
  const parsed = JSON.parse(bytes.toString("utf8"));
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`${licensePath}: must be a JSON object`);
  }
  let declaredLicense = null;
  if (parsed.license !== undefined) {
    if (typeof parsed.license !== "string" || !parsed.license.replace(/[\/\s]/g, "")) {
      throw new Error(`${licensePath}: \`license\` must be a non-empty SPDX expression`);
    }
    declaredLicense = parsed.license.trim();
  }
  if (parsed.dependencies !== undefined) {
    if (!Array.isArray(parsed.dependencies)) {
      throw new Error(`${licensePath}: \`dependencies\` must be an array`);
    }
    for (let i = 0; i < parsed.dependencies.length; i += 1) {
      const dep = parsed.dependencies[i];
      if (!dep || typeof dep !== "object" || Array.isArray(dep)) {
        throw new Error(`${licensePath}: \`dependencies[${i}]\` must be an object`);
      }
      if (typeof dep.name !== "string" || !dep.name.trim()) {
        throw new Error(`${licensePath}: \`dependencies[${i}].name\` must be non-empty`);
      }
      if (typeof dep.license !== "string" || !dep.license.replace(/[\/\s]/g, "")) {
        throw new Error(`${licensePath}: \`dependencies[${i}].license\` must be non-empty`);
      }
    }
  }
  return { bytes, declaredLicense };
}

function stageModule(root, wasmDir, modName, modCfg, allowMissingAssets = false) {
  const { raw, manifest } = readManifest(root, modCfg);
  const targetDir = path.join(wasmDir, "staged", modName);
  fs.rmSync(targetDir, { recursive: true, force: true });
  fs.mkdirSync(targetDir, { recursive: true });
  if (manifest.wasm) {
    const src = resolveWasmSource(wasmDir, manifest.wasm);
    const dest = path.join(targetDir, manifest.wasm);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
  fs.writeFileSync(path.join(targetDir, "module.json"), raw);
  const licenseFile = readOptionalLicenseFile(root, modCfg);
  if (licenseFile) {
    fs.writeFileSync(path.join(targetDir, "license.json"), licenseFile.bytes);
  }
  const assets = collectAssets(root, wasmDir, modName, manifest, modCfg, allowMissingAssets);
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
  const { permissions: uses, provides_channels: providesChannels } = extractAsyncApiSummary(manifest);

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

  const licenseFile = readOptionalLicenseFile(root, modCfg);
  if (licenseFile) {
    const licenseDesc = writeBlob(licenseFile.bytes);
    layers.push({
      mediaType: RIDE_LICENSE_MEDIA_TYPE,
      digest: licenseDesc.digest,
      size: licenseDesc.size,
      annotations: {
        "org.opencontainers.image.title": "license.json",
      },
    });
  }

  const assets = collectAssets(root, wasmDir, modName, manifest, modCfg);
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
    os: "wasip3",
    layerDigests: wasmLayerDigests,
  };
  const configDesc = writeBlob(Buffer.from(`${JSON.stringify(wasmConfig, null, 2)}\n`, "utf8"));

  const manifestAnnotations = {
    "org.opencontainers.image.title": id,
    "org.opencontainers.image.description": modCfg.description,
    "org.opencontainers.image.version": version,
    "org.opencontainers.image.created": builtAt,
    "org.opencontainers.image.revision": gitSha,
    "org.opencontainers.image.licenses": licenseFile?.declaredLicense ?? "MIT OR Apache-2.0",
    "dev.ride.module.id": id,
    "dev.ride.module.essential": String(Boolean(manifest.essential)),
    "dev.ride.protocol": protocol,
    "dev.ride.permissions.uses": uses.join(","),
    ...(providesChannels.length > 0
      ? { "dev.ride.channels.provides": providesChannels.join(",") }
      : {}),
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
          os: "wasip3",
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

function extractAsyncApiSummary(manifest) {
  const api = manifest.asyncapi;
  if (!api || typeof api !== "object") {
    return { permissions: [], provides_channels: [] };
  }
  const channels = api.channels ?? {};
  const operations = Object.values(api.operations ?? {});
  const provides = new Set();
  const external = new Set();
  for (const op of operations) {
    const ref = op?.channel?.$ref ?? "";
    const chKey = ref.startsWith("#/channels/") ? ref.slice("#/channels/".length) : null;
    const ch = chKey ? channels[chKey] : null;
    const addr = typeof ch?.address === "string" ? ch.address.replace(/\{[^}]+\}/g, "*") : null;
    if (!addr) continue;
    const mode = op["x-mode"] ?? "request";
    const action = op.action;
    const isAuth =
      (mode === "request" || mode === "request_stream")
        ? action === "receive"
        : (mode === "publish" || mode === "gather" || mode === "liveliness")
          ? action === "send"
          : false;
    if (isAuth) {
      provides.add(addr);
    } else if (!op["x-optional"]) {
      external.add(addr);
    }
  }
  for (const addr of provides) external.delete(addr);
  return {
    permissions: [...external].sort(),
    provides_channels: [...provides].sort(),
  };
}

export function buildCandidateCatalog(root, moduleNames, { rawTag, builtAt, catalogName, catalogDescription }) {
  const ordered = [
    ...moduleNames.filter((name) => MODULE_CONFIGS[name].meta),
    ...moduleNames.filter((name) => !MODULE_CONFIGS[name].meta),
  ];
  let protocol = null;
  let version = null;
  const modules = ordered.map((modName) => {
    const modCfg = MODULE_CONFIGS[modName];
    const { manifest } = readManifest(root, modCfg);
    const refName = normalizeTag(rawTag, manifest.version, modName);
    protocol ??= manifest.protocol;
    version ??= manifest.version;
    const { permissions, provides_channels } = extractAsyncApiSummary(manifest);
    return {
      id: manifest.id,
      reference: `${manifest.id}:${refName}`,
      name: modCfg.displayName ?? modName,
      summary: modCfg.description,
      version: manifest.version,
      protocol: manifest.protocol,
      ...(manifest.shells && Object.keys(manifest.shells).length > 0
        ? { shells: manifest.shells }
        : {}),
      category: modCfg.category,
      tags: modCfg.tags ?? [],
      permissions,
      provides_channels,
      is_meta: Boolean(modCfg.meta),
    };
  });
  return {
    protocol: protocol ?? "0.1.2",
    version: version ?? "0.0.0",
    catalog: {
      schema: CANDIDATE_SCHEMA_VERSION,
      name: catalogName || "Ride Official Modules",
      description:
        catalogDescription ||
        "Official Ride standard core and optional extension modules (ride-std & ride-std-ext)",
      updated_at: builtAt,
      modules,
    },
  };
}

export function packageCandidateCatalog(
  root,
  distDir,
  gitSha,
  builtAt,
  repoUrl,
  emitOciTar,
  rawTag,
  moduleNames,
  writeMetadata = true,
) {
  const { protocol, version, catalog } = buildCandidateCatalog(root, moduleNames, {
    rawTag,
    builtAt,
  });
  const refName = normalizeTag(rawTag, version, CANDIDATE_CATALOG_NAME);
  const catalogBytes = Buffer.from(`${JSON.stringify(catalog, null, 2)}\n`, "utf8");
  fs.mkdirSync(distDir, { recursive: true });
  fs.writeFileSync(path.join(distDir, `${CANDIDATE_CATALOG_NAME}.json`), catalogBytes);

  const layoutDir = path.join(distDir, `${CANDIDATE_CATALOG_NAME}.oci`);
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

  const emptyConfigDesc = writeBlob(Buffer.from("{}", "utf8"));
  const layerDesc = writeBlob(catalogBytes);

  const manifestAnnotations = {
    "org.opencontainers.image.title": catalog.name,
    "org.opencontainers.image.description": catalog.description,
    "org.opencontainers.image.version": version,
    "org.opencontainers.image.created": builtAt,
    "org.opencontainers.image.revision": gitSha,
    "org.opencontainers.image.licenses": "MIT OR Apache-2.0",
    "dev.ride.protocol": protocol,
  };
  if (repoUrl) {
    manifestAnnotations["org.opencontainers.image.source"] = repoUrl;
  }

  const ociManifest = {
    schemaVersion: 2,
    mediaType: OCI_MANIFEST_MEDIA_TYPE,
    artifactType: RIDE_CANDIDATE_MEDIA_TYPE,
    config: {
      mediaType: OCI_EMPTY_CONFIG_MEDIA_TYPE,
      digest: emptyConfigDesc.digest,
      size: emptyConfigDesc.size,
    },
    layers: [
      {
        mediaType: RIDE_CANDIDATE_MEDIA_TYPE,
        digest: layerDesc.digest,
        size: layerDesc.size,
        annotations: {
          "org.opencontainers.image.title": "candidates.json",
        },
      },
    ],
    annotations: manifestAnnotations,
  };
  const manifestDesc = writeBlob(Buffer.from(`${JSON.stringify(ociManifest, null, 2)}\n`, "utf8"));

  const ociLayoutBytes = Buffer.from(`${JSON.stringify({ imageLayoutVersion: "1.0.0" })}\n`, "utf8");
  fs.writeFileSync(path.join(layoutDir, "oci-layout"), ociLayoutBytes);
  tarEntries.push({ rel: "oci-layout", data: ociLayoutBytes });

  const index = {
    schemaVersion: 2,
    mediaType: OCI_INDEX_MEDIA_TYPE,
    manifests: [
      {
        mediaType: OCI_MANIFEST_MEDIA_TYPE,
        artifactType: RIDE_CANDIDATE_MEDIA_TYPE,
        digest: manifestDesc.digest,
        size: manifestDesc.size,
        annotations: {
          "org.opencontainers.image.ref.name": refName,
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
    tarPath = path.join(distDir, `${CANDIDATE_CATALOG_NAME}-${refName}.oci.tar.gz`);
    fs.writeFileSync(tarPath, buildDeterministicTarGz(tarEntries));
  }
  const metadata = {
    name: CANDIDATE_CATALOG_NAME,
    version,
    protocol,
    refName,
    manifestDigest: manifestDesc.digest,
    layoutDir,
    tarPath,
    moduleCount: catalog.modules.length,
  };
  if (writeMetadata) {
    fs.writeFileSync(
      path.join(distDir, `${CANDIDATE_CATALOG_NAME}-metadata.json`),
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

function verifyDeterminism(distDir, label, first, buildSecond) {
  const verifyDir = path.join(distDir, ".determinism-check");
  fs.rmSync(verifyDir, { recursive: true, force: true });
  try {
    const second = buildSecond(verifyDir);
    assertDeterministicOutputs(first.layoutDir, second.layoutDir);
    if (first.tarPath && second.tarPath) {
      const h1 = sha256Hex(fs.readFileSync(first.tarPath));
      const h2 = sha256Hex(fs.readFileSync(second.tarPath));
      if (h1 !== h2) {
        throw new Error(`determinism check failed for oci.tar.gz: ${h1} !== ${h2}`);
      }
    }
    process.stdout.write(`determinism verified (${label}): ${first.refName} (${first.manifestDigest})\n`);
  } finally {
    fs.rmSync(verifyDir, { recursive: true, force: true });
  }
}

function main() {
  const defaultBuiltAt = new Date().toISOString().replace(/\.\d{3}Z$/, "Z");
  const { values } = parseArgs({
    options: {
      root: { type: "string", default: "." },
      module: { type: "string", default: "ride-std" },
      "wasm-dir": { type: "string", default: "target/wasm32-wasip3/release" },
      "stage-only": { type: "boolean", default: false },
      "skip-ui-build": { type: "boolean", default: false },
      "dist-dir": { type: "string", default: "dist" },
      format: { type: "string", default: "oci" },
      "oci-tar": { type: "boolean", default: true },
      "no-oci-tar": { type: "boolean", default: false },
      catalog: { type: "boolean", default: false },
      "no-catalog": { type: "boolean", default: false },
      "catalog-only": { type: "boolean", default: false },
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
      "Usage: node scripts/package-ride-std.mjs [--root PATH] [--module <crate|ride-std|ride-std-ext|all>] [--wasm-dir PATH] [--stage-only] [--skip-ui-build] [--only-ui TARGETS] [--dist-dir PATH] [--format oci] [--oci-tar] [--no-oci-tar] [--catalog] [--no-catalog] [--catalog-only] [--verify-determinism] [--repo-url URL] [--tag TAG] [--git-sha SHA] [--built-at ISO]\n",
    );
    return;
  }

  if (values.format !== "oci") {
    throw new Error(`unsupported --format: ${values.format} (only \`oci\` is supported)`);
  }

  const targetModule = values["catalog-only"] && values.module === "ride-std" ? "all" : values.module;
  const moduleNames = resolveModuleTargets(targetModule);
  const root = path.resolve(values.root);
  const distDir = path.resolve(root, values["dist-dir"]);
  const gitSha = String(values["git-sha"]).slice(0, 8);
  const emitOciTar = values["oci-tar"] && !values["no-oci-tar"];

  if (!values["catalog-only"]) {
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
        verifyDeterminism(distDir, modName, first, (verifyDir) =>
          packageOciRelease(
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
          ),
        );
      }
    }
  }

  const shouldEmitCatalog =
    values["catalog-only"] ||
    values.catalog ||
    (!values["no-catalog"] && targetModule.trim() === "all");
  if (shouldEmitCatalog) {
    const first = packageCandidateCatalog(
      root,
      distDir,
      gitSha,
      values["built-at"],
      values["repo-url"],
      emitOciTar,
      values.tag,
      moduleNames,
      true,
    );
    if (values["verify-determinism"]) {
      verifyDeterminism(distDir, CANDIDATE_CATALOG_NAME, first, (verifyDir) =>
        packageCandidateCatalog(
          root,
          verifyDir,
          gitSha,
          values["built-at"],
          values["repo-url"],
          emitOciTar,
          values.tag,
          moduleNames,
          true,
        ),
      );
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
