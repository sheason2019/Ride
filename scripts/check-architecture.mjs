#!/usr/bin/env node
/**
 * Mechanical SSOT, Unidirectional Data Flow (UDF), and Acyclic Dependency (DAG)
 * architecture gate for Ride.
 *
 * Enforces:
 *   Gate A: Rust workspace manifest SSOT (`version.workspace`, `[lints] workspace`),
 *           acyclic crate graph, recursive module tree Tarjan SCC cycle-freedom,
 *           zero root back-imports, and strict monotonic layer ranks across all 12 crates.
 *   Gate B: WASM 3-plane contract (`module.json` acyclic DAG, zero `ride-std -> ride-std-ext`,
 *           `wit/guest.wit` imports & `ghcr.io/sheason2019/ride-api/<api>#...` channel literals
 *           backed by `provides`/`dependencies`, byte-identical `wit/deps/*.wit` & skill template).
 *   Gate C: Frontend workspace package DAG (`@ride/tokens < @ride/sdk < @ride/ui < {shell, std-ui}`),
 *           zero runtime deps in `@ride/sdk`, zero cross-package relative imports, file-level
 *           Tarjan SCC cycle-freedom + folder layer ranks, `@tauri-apps/*` isolation,
 *           `tokens.css` freshness (`generate-tokens.ts --check`), and i18n 1:1 parity + zero dead keys.
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

export const RUST_LAYER_RANKS = {
  "crates/ride-kernel": {
    foundation: 0,
    storage: 0,
    auth_store: 1,
    build_info: 1,
    identity: 1,
    locator: 1,
    host: 2,
    auth: 3,
    zenoh_proto: 4,
    wasm: 5,
    module_channel: 6,
    shared_config: 6,
    shared_state: 6,
    zenoh_net: 6,
    bundle: 7,
    runtime: 8,
  },
  "crates/ride-cli": {
    bundle: 0,
    doctor: 0,
    live: 1,
    cli: 2,
  },
  "crates/ride-ratatui": {
    platform: 0,
    types: 0,
    terminal: 1,
    engine: 2,
    runtime: 3,
    screens: 3,
    shell: 4,
    app: 5,
  },
  "crates/ride-tauri": {
    error: 0,
    ext_host: 0,
    protocol: 0,
    vibrancy: 0,
    events: 1,
    commands: 2,
  },
  "crates/ride-std/ride-std-provider": {
    config: 0,
    http: 0,
    protocol: 0,
    types_ext: 0,
    control: 1,
    schema: 2,
    streams: 2,
  },
  "crates/ride-std/ride-std-agent": {
    cancel: 0,
    compact_policy: 0,
    foundation: 0,
    model_cache: 1,
    storage: 1,
    media: 2,
    bus: 3,
    compact: 4,
    runner: 5,
    runtime: 6,
    entities: 7,
  },
  "crates/ride-std/ride-std-client": {
    network: 0,
    protocol: 0,
    sync: 1,
    view: 1,
    client: 2,
  },
  "crates/ride-std/ride-std-chat": {
    config_schema: 0,
    model: 0,
    pending_model: 0,
    virtual_list: 0,
    config_modal_tree: 1,
    ui: 1,
    agents_modal: 2,
    composer: 2,
    config_modal: 2,
    help_card: 2,
    inbox: 2,
    models_modal: 2,
    panel_slot: 2,
    row_render: 2,
    status_bar: 2,
    history: 3,
    state: 4,
    dom: 5,
    view: 6,
    view_actions: 6,
  },
  "crates/ride-std-ext/ride-std-ext-dispatch": {
    instructions_rules: 0,
    tool_types: 0,
    instructions_skills: 1,
    machines: 1,
    client: 2,
    instructions_host: 2,
    tools: 3,
    listing: 4,
    wire: 4,
    server: 5,
  },
  "crates/ride-std-ext/ride-std-ext-subagents": {
    state: 0,
    api: 1,
    tools: 2,
  },
  "crates/ride-std-ext/ride-std-ext-mcp": {
    agent_client: 0,
    http: 0,
    protocol: 0,
    config: 1,
    schema: 2,
    supervisor: 2,
    inbox: 3,
  },
  "crates/ride-std-ext/ride-std-ext-time": {},
};

const WIT_SOURCES = {
  "kernel.wit": "crates/ride-kernel/wit/kernel.wit",
  "provider.wit": "crates/ride-std/ride-std-provider/wit/provider.wit",
  "agent.wit": "crates/ride-std/ride-std-agent/wit/agent.wit",
  "client.wit": "crates/ride-std/ride-std-client/wit/client.wit",
  "ratatui.wit": "crates/ride-ratatui/wit/ratatui.wit",
  "tauri.wit": "crates/ride-tauri/wit/tauri.wit",
  "clocks.wit": "crates/ride-std/ride-std-provider/wit/deps/clocks.wit",
  "http.wit": "crates/ride-std/ride-std-provider/wit/deps/http.wit",
};

const EXTRA_WIT_COPIES = [
  {
    copy: ".agents/skills/ride-bundle-authoring/templates/kernel-wasm/wit/kernel.wit",
    source: "crates/ride-kernel/wit/kernel.wit",
  },
];

const WIT_PACKAGE_TO_API = {
  "ride:std-provider": "ghcr.io/sheason2019/ride-api/provider",
  "ride:std-agent": "ghcr.io/sheason2019/ride-api/agent",
  "ride:std-client": "ghcr.io/sheason2019/ride-api/client",
};

const WIT_ROOT_ALLOWED = new Set(["ride", "wasi", "exports", "wit_future", "wit_stream"]);
const SHELL_EXT_WIT_PREFIXES = ["ride:kernel/", "wasi:", "ride:ratatui/", "ride:tauri/"];

const FRONTEND_PACKAGES = {
  "@ride/tokens": { dir: "crates/ride-tauri/ui/packages/tokens", rank: 0 },
  "@ride/sdk": { dir: "crates/ride-tauri/ui/packages/sdk", rank: 1 },
  "@ride/ui": { dir: "crates/ride-tauri/ui/packages/ui", rank: 2 },
  "@ride/shell": { dir: "crates/ride-tauri/ui/apps/shell", rank: 3 },
  "@ride/std-ui": { dir: "crates/ride-std/ui", rank: 3 },
};

const FRONTEND_FOLDER_RANKS = {
  "crates/ride-tauri/ui/packages/ui/src": {
    lib: 0,
    hooks: 0,
    components: 1,
    "<entry>": 2,
  },
  "crates/ride-tauri/ui/apps/shell/src": {
    i18n: 0,
    state: 1,
    components: 2,
    layout: 2,
    microfrontends: 2,
    screens: 3,
    "<entry>": 4,
  },
  "crates/ride-std/ui/src": {
    shared: 0,
    config: 1,
    chat: 2,
    "<entry>": 3,
  },
};

const TAURI_ALLOWED_FILES = new Set([
  "crates/ride-tauri/ui/apps/shell/src/state/hostApi.ts",
  "crates/ride-tauri/ui/apps/shell/src/state/hostBridge.ts",
]);

const I18N_APPS = [
  {
    name: "@ride/shell",
    i18nDir: "crates/ride-tauri/ui/apps/shell/src/i18n",
    scanDirs: ["crates/ride-tauri/ui/apps/shell/src", "crates/ride-tauri/ui/packages/ui/src"],
  },
  {
    name: "@ride/std-ui",
    i18nDir: "crates/ride-std/ui/src/i18n",
    scanDirs: ["crates/ride-std/ui/src", "crates/ride-tauri/ui/packages/ui/src"],
  },
];

const WORKSPACE_CRATES = Object.keys(RUST_LAYER_RANKS);
const WASM_MANIFESTS = [
  "crates/ride-std/module.json",
  "crates/ride-std/ride-std-provider/module.json",
  "crates/ride-std/ride-std-agent/module.json",
  "crates/ride-std/ride-std-client/module.json",
  "crates/ride-std/ride-std-chat/module.json",
  "crates/ride-std-ext/module.json",
  "crates/ride-std-ext/ride-std-ext-dispatch/module.json",
  "crates/ride-std-ext/ride-std-ext-subagents/module.json",
  "crates/ride-std-ext/ride-std-ext-mcp/module.json",
  "crates/ride-std-ext/ride-std-ext-time/module.json",
];

function relPosix(root, absPath) {
  return path.relative(root, absPath).split(path.sep).join("/");
}

function stripCfgTestTail(src) {
  const m = /^#\[cfg\(test\)\]/m.exec(src);
  return m ? src.slice(0, m.index) : src;
}

/**
 * Strip line/block comments and blank out string contents (preserving newlines)
 * so Rust/TS regex scans ignore commented-out code and literal text.
 */
export function stripCommentsAndStrings(
  src,
  { keepStrings = false, allowLifetimes = true } = {},
) {
  let out = "";
  let i = 0;
  const n = src.length;
  while (i < n) {
    const ch = src[i];
    const next = src[i + 1];
    // Always lex raw strings before comment detection so `r#"http://..."#` or `r#"/*"#`
    // cannot trigger comment stripping when keepStrings is true.
    if (allowLifetimes && ch === "r" && (next === '"' || next === "#")) {
      let hashes = 0;
      let j = i + 1;
      while (src[j] === "#") {
        hashes++;
        j++;
      }
      if (src[j] === '"') {
        const closing = '"' + "#".repeat(hashes);
        j++;
        while (j < n && !src.startsWith(closing, j)) j++;
        const end = Math.min(n, j + closing.length);
        const lit = src.slice(i, end);
        if (keepStrings) {
          out += lit;
        } else {
          out += '""' + "\n".repeat((lit.match(/\n/g) ?? []).length);
        }
        i = end;
        continue;
      }
    }
    if (ch === '"' || ch === "'" || ch === "`") {
      const quote = ch;
      if (allowLifetimes && quote === "'" && /[a-zA-Z_]/.test(next ?? "") && src[i + 2] !== "'") {
        out += ch;
        i++;
        continue;
      }
      let j = i + 1;
      while (j < n && src[j] !== quote) {
        if (src[j] === "\\") {
          j += 2;
          continue;
        }
        j++;
      }
      const end = Math.min(n, j + 1);
      const lit = src.slice(i, end);
      if (keepStrings) {
        out += lit;
      } else {
        out += quote + quote + "\n".repeat((lit.match(/\n/g) ?? []).length);
      }
      i = end;
      continue;
    }
    if (ch === "/" && next === "/") {
      while (i < n && src[i] !== "\n") i++;
      continue;
    }
    if (ch === "/" && next === "*") {
      i += 2;
      while (i < n && !(src[i] === "*" && src[i + 1] === "/")) {
        if (src[i] === "\n") out += "\n";
        i++;
      }
      i += 2;
      continue;
    }
    out += ch;
    i++;
  }
  return out;
}

export function findTarjanSccs(nodes, edgesMap) {
  let index = 0;
  const indices = new Map();
  const lowlink = new Map();
  const onStack = new Set();
  const stack = [];
  const cycles = [];

  function strongConnect(v) {
    indices.set(v, index);
    lowlink.set(v, index);
    index++;
    stack.push(v);
    onStack.add(v);

    for (const w of edgesMap.get(v) ?? []) {
      if (!indices.has(w)) {
        strongConnect(w);
        lowlink.set(v, Math.min(lowlink.get(v), lowlink.get(w)));
      } else if (onStack.has(w)) {
        lowlink.set(v, Math.min(lowlink.get(v), indices.get(w)));
      }
    }

    if (lowlink.get(v) === indices.get(v)) {
      const component = [];
      while (true) {
        const w = stack.pop();
        onStack.delete(w);
        component.push(w);
        if (w === v) break;
      }
      if (component.length > 1) {
        cycles.push(component.sort());
      }
    }
  }

  for (const node of [...nodes].sort()) {
    if (!indices.has(node)) {
      strongConnect(node);
    }
  }
  return cycles;
}

function parseTomlSection(tomlText, sectionHeader) {
  const lines = tomlText.split(/\r?\n/);
  let inSection = false;
  const out = [];
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed.startsWith("[")) {
      inSection = trimmed === sectionHeader;
      continue;
    }
    if (inSection) out.push(line);
  }
  return out.join("\n");
}

function parseCargoMembers(cargoText) {
  const m = /^members\s*=\s*\[([\s\S]*?)\]/m.exec(cargoText);
  return m ? [...m[1].matchAll(/"([^"]+)"/g)].map((hit) => hit[1]) : [];
}

function parseCargoName(cargoText) {
  const pkg = parseTomlSection(cargoText, "[package]");
  const m = /^\s*name\s*=\s*"([^"]+)"/m.exec(pkg);
  return m ? m[1] : null;
}

function parseCargoLocalDeps(cargoText, crateNameSet) {
  const deps = new Set();
  const sections = ["[dependencies]", "[dev-dependencies]", "[build-dependencies]"];
  const allSectionRe = /^\[(?:[^\]]*dependencies[^\]]*)\]/gm;
  const lines = cargoText.split(/\r?\n/);
  let inDeps = false;
  for (const line of lines) {
    const trimmed = line.trim();
    if (trimmed.startsWith("[")) {
      inDeps = sections.includes(trimmed) || allSectionRe.test(trimmed);
      allSectionRe.lastIndex = 0;
      continue;
    }
    if (!inDeps || trimmed.startsWith("#") || !trimmed) continue;
    const eq = trimmed.match(/^([a-zA-Z0-9_-]+)\s*=/);
    if (!eq) continue;
    const depKey = eq[1];
    const pkgMatch = trimmed.match(/package\s*=\s*"([^"]+)"/);
    const depName = pkgMatch ? pkgMatch[1] : depKey;
    if (crateNameSet.has(depName)) deps.add(depName);
  }
  return deps;
}

function parseRustModuleTree(root, crateRel, crateSrcDir, entryFile) {
  const entryAbs = path.resolve(crateSrcDir, entryFile);
  const entryCode = stripCommentsAndStrings(stripCfgTestTail(fs.readFileSync(entryAbs, "utf8")));
  const modRe =
    /(?:#\[path\s*=\s*"([^"]+)"\]\s*)?(?:pub(?:\([^)]*\))?\s+)?mod\s+([a-zA-Z0-9_]+)\s*;/g;

  const topMods = new Map();
  for (const m of entryCode.matchAll(modRe)) {
    const [, customPath, name] = m;
    const file = customPath
      ? path.join(crateSrcDir, customPath)
      : fs.existsSync(path.join(crateSrcDir, `${name}.rs`))
        ? path.join(crateSrcDir, `${name}.rs`)
        : path.join(crateSrcDir, name, "mod.rs");
    topMods.set(name, path.resolve(file));
  }

  const fileToTop = new Map([[entryAbs, "<root>"]]);
  const parentFile = new Map([[entryAbs, null]]);

  function walk(absFile, top) {
    if (!fs.existsSync(absFile) || fileToTop.has(absFile)) return;
    fileToTop.set(absFile, top);
    const code = stripCommentsAndStrings(stripCfgTestTail(fs.readFileSync(absFile, "utf8")));
    const baseDir = path.dirname(absFile);
    const childDir =
      path.basename(absFile) === "mod.rs"
        ? baseDir
        : path.join(baseDir, path.basename(absFile, ".rs"));
    for (const m of code.matchAll(modRe)) {
      const [, customPath, sub] = m;
      const subFile = customPath
        ? path.join(baseDir, customPath)
        : fs.existsSync(path.join(childDir, `${sub}.rs`))
          ? path.join(childDir, `${sub}.rs`)
          : fs.existsSync(path.join(childDir, sub, "mod.rs"))
            ? path.join(childDir, sub, "mod.rs")
            : path.join(baseDir, `${sub}.rs`);
      const resolved = path.resolve(subFile);
      parentFile.set(resolved, absFile);
      walk(resolved, top);
    }
  }

  for (const [name, abs] of topMods) {
    parentFile.set(abs, entryAbs);
    walk(abs, name);
  }

  const edges = new Map([...topMods.keys()].map((k) => [k, new Set()]));
  const edgeEvidence = new Map();
  const rootBacks = [];

  for (const [abs, top] of fileToTop) {
    if (top === "<root>") continue;
    const code = stripCommentsAndStrings(stripCfgTestTail(fs.readFileSync(abs, "utf8")));
    const rel = relPosix(root, abs);
    const recordEdge = (target, refKind) => {
      if (target === top) return;
      edges.get(top).add(target);
      const key = `${top}->${target}`;
      if (!edgeEvidence.has(key)) edgeEvidence.set(key, `${rel} (${refKind})`);
    };

    for (const m of code.matchAll(/\bcrate::([a-zA-Z0-9_]+)/g)) {
      const target = m[1];
      if (topMods.has(target)) {
        recordEdge(target, `crate::${target}`);
      } else if (!WIT_ROOT_ALLOWED.has(target)) {
        rootBacks.push(`${rel} -> crate::${target}`);
      }
    }

    const parent = parentFile.get(abs);
    if (parent && fileToTop.get(parent) === "<root>") {
      for (const m of code.matchAll(/\bsuper::([a-zA-Z0-9_]+)/g)) {
        const target = m[1];
        if (topMods.has(target)) {
          recordEdge(target, `super::${target}`);
        } else if (!WIT_ROOT_ALLOWED.has(target)) {
          rootBacks.push(`${rel} -> super::${target}`);
        }
      }
    }
  }

  return { crateRel, topMods: [...topMods.keys()], edges, edgeEvidence, rootBacks };
}

export function checkRustArchitecture(root, layerRanks = RUST_LAYER_RANKS) {
  const errors = [];
  const rootCargoPath = path.join(root, "Cargo.toml");
  if (!fs.existsSync(rootCargoPath)) {
    return [`Missing root Cargo.toml at ${rootCargoPath}`];
  }
  const members = parseCargoMembers(fs.readFileSync(rootCargoPath, "utf8"));
  const memberSet = new Set(members);
  const nameToCrate = new Map();
  const crateTexts = new Map();

  for (const rel of members) {
    const cargoPath = path.join(root, rel, "Cargo.toml");
    if (!fs.existsSync(cargoPath)) {
      errors.push(`[Gate A] Missing member Cargo.toml: ${rel}/Cargo.toml`);
      continue;
    }
    const text = fs.readFileSync(cargoPath, "utf8");
    crateTexts.set(rel, text);
    const pkgSection = parseTomlSection(text, "[package]");
    if (!/^\s*version\.workspace\s*=\s*true\s*$/m.test(pkgSection)) {
      errors.push(`[Gate A] ${rel}/Cargo.toml must declare \`version.workspace = true\``);
    }
    const lintsSection = parseTomlSection(text, "[lints]");
    if (!/^\s*workspace\s*=\s*true\s*$/m.test(lintsSection)) {
      errors.push(`[Gate A] ${rel}/Cargo.toml must declare \`[lints] workspace = true\``);
    }
    const name = parseCargoName(text);
    if (name) nameToCrate.set(name, rel);
  }

  const crateNames = new Set(nameToCrate.keys());
  const crateEdges = new Map();
  for (const [rel, text] of crateTexts) {
    const deps = parseCargoLocalDeps(text, crateNames);
    crateEdges.set(rel, new Set([...deps].map((d) => nameToCrate.get(d))));
    if (rel.startsWith("crates/ride-std/") || rel.startsWith("crates/ride-std-ext/")) {
      if (deps.size > 0) {
        errors.push(`[Gate A] WASM crate ${rel} must have zero workspace Rust crate deps (found ${[...deps].join(", ")})`);
      }
    }
  }
  for (const cyc of findTarjanSccs(members, crateEdges)) {
    errors.push(`[Gate A] Workspace crate dependency cycle: ${cyc.join(" <-> ")}`);
  }

  for (const crateRel of Object.keys(layerRanks)) {
    if (!memberSet.has(crateRel)) {
      errors.push(`[Gate A] Configured layer-rank crate missing from workspace members: ${crateRel}`);
      continue;
    }
    const srcDir = path.join(root, crateRel, "src");
    const entry = fs.existsSync(path.join(srcDir, "lib.rs"))
      ? "lib.rs"
      : fs.existsSync(path.join(srcDir, "main.rs"))
        ? "main.rs"
        : null;
    if (!entry) {
      errors.push(`[Gate A] ${crateRel}/src missing lib.rs/main.rs`);
      continue;
    }

    const parsed = parseRustModuleTree(root, crateRel, srcDir, entry);
    const cycles = findTarjanSccs(parsed.topMods, parsed.edges);
    for (const cyc of cycles) {
      errors.push(`[Gate A] ${crateRel} module cycle: ${cyc.join(" <-> ")}`);
    }
    for (const back of parsed.rootBacks) {
      errors.push(`[Gate A] ${crateRel} root back-import: ${back}`);
    }

    const ranks = layerRanks[crateRel];
    for (const modName of parsed.topMods) {
      if (!(modName in ranks)) {
        errors.push(`[Gate A] ${crateRel} module \`${modName}\` is missing from RUST_LAYER_RANKS`);
      }
    }
    for (const [caller, targets] of parsed.edges) {
      if (!(caller in ranks)) continue;
      for (const target of targets) {
        if (!(target in ranks)) continue;
        if (ranks[target] >= ranks[caller]) {
          const ev = parsed.edgeEvidence.get(`${caller}->${target}`) ?? "";
          errors.push(
            `[Gate A] ${crateRel} layer inversion: \`${caller}\` (rank ${ranks[caller]}) -> \`${target}\` (rank ${ranks[target]}) at ${ev}`,
          );
        }
      }
    }
  }

  return errors;
}

function walkFiles(dir, { excludeDirs = [], match = () => true } = {}) {
  const out = [];
  if (!fs.existsSync(dir)) return out;
  for (const ent of fs.readdirSync(dir, { withFileTypes: true })) {
    if (ent.isDirectory()) {
      if (excludeDirs.includes(ent.name)) continue;
      out.push(...walkFiles(path.join(dir, ent.name), { excludeDirs, match }));
    } else {
      const full = path.join(dir, ent.name);
      if (match(full, ent.name)) out.push(full);
    }
  }
  return out;
}

function stripVersion(id) {
  const at = id.indexOf("@");
  return at === -1 ? id : id.slice(0, at);
}

export function checkWasmContracts(root, manifestPaths = WASM_MANIFESTS) {
  const errors = [];
  const manifests = new Map();
  const ifaceToOwners = new Map();

  for (const rel of manifestPaths) {
    const full = path.join(root, rel);
    if (!fs.existsSync(full)) {
      errors.push(`[Gate B] Missing module.json: ${rel}`);
      continue;
    }
    const data = JSON.parse(fs.readFileSync(full, "utf8"));
    manifests.set(rel, data);
    for (const p of data.provides ?? []) {
      const base = stripVersion(p);
      if (!ifaceToOwners.has(base)) ifaceToOwners.set(base, []);
      ifaceToOwners.get(base).push(rel);
    }
  }

  const edges = new Map([...manifests.keys()].map((k) => [k, new Set()]));
  for (const [rel, data] of manifests) {
    const isCorePlane = rel.startsWith("crates/ride-std/");
    const allowedIfaces = new Set([
      ...(data.provides ?? []).map(stripVersion),
      ...(data.dependencies ?? [])
        .map((d) => (typeof d === "string" ? d : d.interface ?? ""))
        .filter(Boolean)
        .map(stripVersion),
    ]);

    for (const dep of data.dependencies ?? []) {
      const depIface = typeof dep === "string" ? dep : dep.interface;
      if (!depIface) continue;
      const owners = ifaceToOwners.get(stripVersion(depIface)) ?? [];
      for (const ownerRel of owners) {
        if (ownerRel === rel) continue;
        edges.get(rel).add(ownerRel);
        if (isCorePlane && ownerRel.startsWith("crates/ride-std-ext/")) {
          errors.push(`[Gate B] Plane inversion: ${rel} depends on extension ${ownerRel} via ${depIface}`);
        }
      }
    }

    const crateDir = path.dirname(path.join(root, rel));
    const guestWit = path.join(crateDir, "wit/guest.wit");
    if (fs.existsSync(guestWit)) {
      const txt = stripCommentsAndStrings(fs.readFileSync(guestWit, "utf8"), {
        keepStrings: true,
        allowLifetimes: false,
      });
      for (const m of txt.matchAll(/\bimport\s+([^;\s]+)\s*;/g)) {
        const imp = m[1];
        if (!imp.includes(":")) continue; // local package interface
        if (SHELL_EXT_WIT_PREFIXES.some((prefix) => imp.startsWith(prefix))) continue;
        const pkg = imp.split("/")[0];
        const api = WIT_PACKAGE_TO_API[pkg];
        if (!api) {
          errors.push(`[Gate B] ${relPosix(root, guestWit)} imports unmapped WIT interface \`${imp}\``);
        } else if (!allowedIfaces.has(api)) {
          errors.push(
            `[Gate B] ${relPosix(root, guestWit)} imports \`${imp}\` but ${rel} neither provides nor depends on \`${api}\``,
          );
        }
      }
    }

    const srcDir = path.join(crateDir, "src");
    const selfId = data.id ?? "";
    const rsFiles = walkFiles(srcDir, {
      excludeDirs: ["tests", "target"],
      match: (_full, name) => name.endsWith(".rs"),
    });
    for (const f of rsFiles) {
      const code = stripCommentsAndStrings(stripCfgTestTail(fs.readFileSync(f, "utf8")), {
        keepStrings: true,
      });
      for (const m of code.matchAll(/"(ghcr\.io\/sheason2019\/ride-api\/[a-z0-9-]+)#[^"]*"/g)) {
        const api = m[1];
        if (selfId === api || allowedIfaces.has(api)) continue;
        errors.push(
          `[Gate B] ${relPosix(root, f)} references channel \`${m[0].slice(1, -1)}\` without \`${api}\` in ${rel} provides/dependencies`,
        );
      }
    }
  }

  for (const cyc of findTarjanSccs(manifests.keys(), edges)) {
    errors.push(`[Gate B] module.json dependency cycle: ${cyc.join(" <-> ")}`);
  }

  // WIT vendor SSOT parity
  const witCopies = walkFiles(path.join(root, "crates"), {
    excludeDirs: ["target", "node_modules", "dist"],
    match: (full, name) => {
      const rel = relPosix(root, full);
      return name.endsWith(".wit") && rel.includes("/wit/deps/") && !rel.includes("/tests/fixtures/");
    },
  }).sort();

  for (const copyAbs of witCopies) {
    const copyRel = relPosix(root, copyAbs);
    const base = path.basename(copyAbs);
    const srcRel = WIT_SOURCES[base];
    if (!srcRel) {
      errors.push(`[Gate B] ${copyRel}: no canonical source declared in WIT_SOURCES`);
      continue;
    }
    const srcAbs = path.join(root, srcRel);
    if (!fs.existsSync(srcAbs)) {
      errors.push(`[Gate B] Missing canonical WIT source: ${srcRel}`);
      continue;
    }
    if (copyAbs === srcAbs) continue;
    if (!fs.readFileSync(copyAbs).equals(fs.readFileSync(srcAbs))) {
      errors.push(`[Gate B] WIT drift: ${copyRel} differs from ${srcRel}`);
    }
  }

  for (const extra of EXTRA_WIT_COPIES) {
    const copyAbs = path.join(root, extra.copy);
    const srcAbs = path.join(root, extra.source);
    if (!fs.existsSync(copyAbs)) {
      errors.push(`[Gate B] Missing skill WIT template copy: ${extra.copy}`);
      continue;
    }
    if (!fs.existsSync(srcAbs) || !fs.readFileSync(copyAbs).equals(fs.readFileSync(srcAbs))) {
      errors.push(`[Gate B] WIT drift: ${extra.copy} differs from ${extra.source}`);
    }
  }

  return errors;
}

function resolveTsImport(fromFile, spec) {
  const base = path.resolve(path.dirname(fromFile), spec);
  for (const cand of [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    `${base}.js`,
    `${base}.mjs`,
    path.join(base, "index.ts"),
    path.join(base, "index.tsx"),
  ]) {
    if (fs.existsSync(cand) && fs.statSync(cand).isFile()) return cand;
  }
  return null;
}

function collectJsonKeys(obj, prefix = "") {
  const keys = [];
  for (const [k, v] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) {
      keys.push(...collectJsonKeys(v, full));
    } else {
      keys.push(full);
    }
  }
  return keys;
}

export function checkFrontendArchitecture(root, { checkTokensFreshness = true } = {}) {
  const errors = [];
  const pkgNames = Object.keys(FRONTEND_PACKAGES);
  const pkgEdges = new Map(pkgNames.map((n) => [n, new Set()]));

  for (const [pkgName, info] of Object.entries(FRONTEND_PACKAGES)) {
    const pkgJsonPath = path.join(root, info.dir, "package.json");
    if (!fs.existsSync(pkgJsonPath)) {
      errors.push(`[Gate C] Missing frontend package.json: ${info.dir}/package.json`);
      continue;
    }
    const pkgJson = JSON.parse(fs.readFileSync(pkgJsonPath, "utf8"));
    if (pkgName === "@ride/sdk" && pkgJson.dependencies && Object.keys(pkgJson.dependencies).length > 0) {
      errors.push(
        `[Gate C] @ride/sdk must have zero runtime dependencies (found ${Object.keys(pkgJson.dependencies).join(", ")})`,
      );
    }
    const allDeps = {
      ...(pkgJson.dependencies ?? {}),
      ...(pkgJson.devDependencies ?? {}),
    };
    for (const dep of Object.keys(allDeps)) {
      if (dep in FRONTEND_PACKAGES && dep !== pkgName) {
        pkgEdges.get(pkgName).add(dep);
      }
    }

    const pkgRoot = path.resolve(root, info.dir);
    const srcRoot = path.join(pkgRoot, "src");
    const tsFiles = walkFiles(srcRoot, {
      excludeDirs: ["__tests__", "dist", "node_modules"],
      match: (_full, name) => /\.(ts|tsx|js|mjs)$/.test(name) && !/\.(test|spec)\.(ts|tsx|js|mjs)$/.test(name),
    });
    const cssFiles = walkFiles(srcRoot, {
      excludeDirs: ["__tests__", "dist", "node_modules"],
      match: (_full, name) => name.endsWith(".css"),
    });

    const fileSet = new Set(tsFiles.filter((f) => /\.(ts|tsx)$/.test(f)));
    const fileEdges = new Map([...fileSet].map((f) => [f, new Set()]));
    const folderRanks = FRONTEND_FOLDER_RANKS[relPosix(root, srcRoot)] ?? null;
    const groupOf = (absFile) => {
      const parts = path.relative(srcRoot, absFile).split(path.sep);
      return parts.length === 1 ? "<entry>" : parts[0];
    };

    for (const f of tsFiles) {
      const relFile = relPosix(root, f);
      const code = stripCommentsAndStrings(fs.readFileSync(f, "utf8"), { keepStrings: true, allowLifetimes: false });
      const importRe =
        /(?:import|export)\s+(?:type\s+)?(?:[\s\S]*?\s+from\s+)?["']([^"']+)["']|import\(\s*["']([^"']+)["']\s*\)/g;
      for (const m of code.matchAll(importRe)) {
        const spec = m[1] || m[2];
        if (!spec) continue;
        if (spec.startsWith("@tauri-apps/") && !TAURI_ALLOWED_FILES.has(relFile)) {
          errors.push(`[Gate C] Unauthorized @tauri-apps import \`${spec}\` in ${relFile}`);
        }
        for (const targetPkg of pkgNames) {
          if (spec === targetPkg || spec.startsWith(`${targetPkg}/`)) {
            if (targetPkg !== pkgName) pkgEdges.get(pkgName).add(targetPkg);
          }
        }
        if (spec.startsWith(".")) {
          const target = resolveTsImport(f, spec);
          if (!target) continue;
          if (!target.startsWith(pkgRoot + path.sep)) {
            errors.push(`[Gate C] Cross-package relative import \`${spec}\` in ${relFile}`);
            continue;
          }
          if (fileSet.has(f) && fileSet.has(target) && target !== f) {
            fileEdges.get(f).add(target);
            if (folderRanks) {
              const fg = groupOf(f);
              const tg = groupOf(target);
              if (fg !== tg) {
                if (!(fg in folderRanks) || !(tg in folderRanks)) {
                  errors.push(`[Gate C] Unranked folder edge ${fg} -> ${tg} in ${relFile}`);
                } else if (folderRanks[tg] >= folderRanks[fg]) {
                  errors.push(
                    `[Gate C] Folder layer inversion in ${relPosix(root, srcRoot)}: \`${fg}\` (rank ${folderRanks[fg]}) -> \`${tg}\` (rank ${folderRanks[tg]}) at ${relFile}`,
                  );
                }
              }
            }
          }
        }
      }
    }

    for (const f of cssFiles) {
      const relFile = relPosix(root, f);
      const css = stripCommentsAndStrings(fs.readFileSync(f, "utf8"), { keepStrings: true, allowLifetimes: false });
      for (const m of css.matchAll(/@import\s+(?:url\()?["']([^"']+)["']\)?/g)) {
        const spec = m[1];
        if (!spec.startsWith(".")) continue;
        const target = path.resolve(path.dirname(f), spec);
        if (!target.startsWith(pkgRoot + path.sep)) {
          errors.push(`[Gate C] Cross-package relative CSS @import \`${spec}\` in ${relFile}`);
        }
      }
    }

    for (const cyc of findTarjanSccs(fileSet, fileEdges)) {
      errors.push(
        `[Gate C] Circular TS/TSX import in ${info.dir}: ${cyc.map((f) => relPosix(root, f)).join(" <-> ")}`,
      );
    }
  }

  for (const [caller, deps] of pkgEdges) {
    const callerRank = FRONTEND_PACKAGES[caller].rank;
    for (const dep of deps) {
      const depRank = FRONTEND_PACKAGES[dep].rank;
      if (depRank >= callerRank) {
        errors.push(
          `[Gate C] Frontend package DAG violation: ${caller} (rank ${callerRank}) -> ${dep} (rank ${depRank})`,
        );
      }
    }
  }
  for (const cyc of findTarjanSccs(pkgNames, pkgEdges)) {
    errors.push(`[Gate C] Frontend package cycle: ${cyc.join(" <-> ")}`);
  }

  if (checkTokensFreshness) {
    const uiDir = path.join(root, "crates/ride-tauri/ui");
    try {
      execFileSync(
        "pnpm",
        ["--dir", uiDir, "--filter", "@ride/tokens", "exec", "tsx", "scripts/generate-tokens.ts", "--check"],
        { cwd: root, stdio: ["ignore", "pipe", "pipe"], encoding: "utf8" },
      );
    } catch (err) {
      const detail = (err.stderr || err.stdout || err.message).toString().trim();
      errors.push(`[Gate C] tokens.css freshness check failed: ${detail}`);
    }
  }

  // i18n SSOT parity & zero dead keys
  for (const app of I18N_APPS) {
    const enPath = path.join(root, app.i18nDir, "en.json");
    const zhPath = path.join(root, app.i18nDir, "zh.json");
    if (!fs.existsSync(enPath) || !fs.existsSync(zhPath)) {
      errors.push(`[Gate C] Missing i18n dictionary in ${app.i18nDir}`);
      continue;
    }
    const enKeys = new Set(collectJsonKeys(JSON.parse(fs.readFileSync(enPath, "utf8"))));
    const zhKeys = new Set(collectJsonKeys(JSON.parse(fs.readFileSync(zhPath, "utf8"))));
    for (const k of enKeys) {
      if (!zhKeys.has(k)) errors.push(`[Gate C] ${app.name} i18n key missing in zh.json: ${k}`);
    }
    for (const k of zhKeys) {
      if (!enKeys.has(k)) errors.push(`[Gate C] ${app.name} i18n key missing in en.json: ${k}`);
    }

    let corpus = "";
    for (const scanRel of app.scanDirs) {
      const files = walkFiles(path.join(root, scanRel), {
        excludeDirs: ["__tests__", "dist", "node_modules", "i18n"],
        match: (_full, name) => /\.(ts|tsx)$/.test(name) && !/\.(test|spec)\.(ts|tsx)$/.test(name),
      });
      for (const f of files) corpus += "\n" + fs.readFileSync(f, "utf8");
    }

    for (const k of enKeys) {
      const base = k.replace(/_(?:zero|one|two|few|many|other)$/, "");
      const needleRe = new RegExp(`["'\`]${base.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}["'\`]`);
      if (!needleRe.test(corpus)) {
        errors.push(`[Gate C] ${app.name} dead i18n key (unused in src): ${k}`);
      }
    }
  }

  return errors;
}

export function checkArchitecture(root, opts = {}) {
  const errors = [
    ...checkRustArchitecture(root, opts.layerRanks),
    ...checkWasmContracts(root, opts.manifestPaths),
    ...checkFrontendArchitecture(root, opts),
  ];
  return { ok: errors.length === 0, errors };
}

function main() {
  const root = path.resolve(import.meta.dirname, "..");
  const result = checkArchitecture(root);
  if (!result.ok) {
    console.error(`[ARCH: FAIL] ${result.errors.length} architecture violation(s):`);
    for (const err of result.errors) console.error(`  - ${err}`);
    process.exit(1);
  }
  console.log("architecture ok: Rust 12-crate DAG, WASM 3-plane contracts, Frontend DAG & SSOT verified");
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
