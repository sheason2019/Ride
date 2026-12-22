import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  checkArchitecture,
  checkFrontendArchitecture,
  checkRustArchitecture,
  checkWasmContracts,
  findTarjanSccs,
} from "./check-architecture.mjs";

function makeTempDir(prefix) {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

function writeFile(root, rel, content) {
  const full = path.join(root, rel);
  fs.mkdirSync(path.dirname(full), { recursive: true });
  fs.writeFileSync(full, content, "utf8");
}

test("real repository passes all architecture checks", () => {
  const root = path.resolve(import.meta.dirname, "..");
  const result = checkArchitecture(root);
  assert.deepEqual(result.errors, []);
  assert.equal(result.ok, true);
});

test("findTarjanSccs detects multi-node cycles and ignores acyclic chains", () => {
  const acyclic = new Map([
    ["a", new Set(["b"])],
    ["b", new Set(["c"])],
    ["c", new Set()],
  ]);
  assert.deepEqual(findTarjanSccs(["a", "b", "c"], acyclic), []);

  const cyclic = new Map([
    ["a", new Set(["b"])],
    ["b", new Set(["c"])],
    ["c", new Set(["a"])],
    ["d", new Set()],
  ]);
  assert.deepEqual(findTarjanSccs(["a", "b", "c", "d"], cyclic), [["a", "b", "c"]]);
});

test("checkRustArchitecture catches layer inversion, cycles, root back-imports, and manifest drift", () => {
  const dir = makeTempDir("ride-arch-rust-");
  try {
    writeFile(
      dir,
      "Cargo.toml",
      '[workspace]\nmembers = ["crates/demo"]\n[workspace.package]\nversion = "0.1.0"\n',
    );
    writeFile(
      dir,
      "crates/demo/Cargo.toml",
      '[package]\nname = "demo"\nversion = "0.1.0"\n',
    );
    writeFile(
      dir,
      "crates/demo/src/lib.rs",
      "mod low;\nmod high;\npub fn root_only() {}\n",
    );
    writeFile(
      dir,
      "crates/demo/src/low.rs",
      "use crate::high;\nuse super::missing_root_fn;\npub fn f() { high::g(); missing_root_fn(); }\n",
    );
    writeFile(
      dir,
      "crates/demo/src/high.rs",
      "use crate::low;\npub fn g() { low::f(); }\n",
    );
    const errors = checkRustArchitecture(dir, {
      "crates/demo": { low: 0, high: 1 },
    });
    assert.ok(errors.some((e) => e.includes("version.workspace = true")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("[lints] workspace = true")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("module cycle")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("root back-import")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("layer inversion")), errors.join("\n"));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("checkWasmContracts catches ride-std -> ride-std-ext edge and undeclared channel/WIT import", () => {
  const dir = makeTempDir("ride-arch-wasm-");
  try {
    writeFile(
      dir,
      "crates/ride-std/core-mod/module.json",
      JSON.stringify({
        id: "ghcr.io/sheason2019/ride-std-core",
        provides: ["ghcr.io/sheason2019/ride-api/core"],
        dependencies: [{ interface: "ghcr.io/sheason2019/ride-api/ext" }],
      }),
    );
    writeFile(
      dir,
      "crates/ride-std/core-mod/wit/guest.wit",
      "world g { import ride:std-agent/api@0.1.0; }\n",
    );
    writeFile(
      dir,
      "crates/ride-std/core-mod/src/lib.rs",
      'const CH: &str = "ghcr.io/sheason2019/ride-api/provider#rpc";\n',
    );
    writeFile(
      dir,
      "crates/ride-std-ext/ext-mod/module.json",
      JSON.stringify({
        id: "ghcr.io/sheason2019/ride-std-ext-mod",
        provides: ["ghcr.io/sheason2019/ride-api/ext"],
        dependencies: [],
      }),
    );
    const errors = checkWasmContracts(dir, [
      "crates/ride-std/core-mod/module.json",
      "crates/ride-std-ext/ext-mod/module.json",
    ]);
    assert.ok(errors.some((e) => e.includes("Plane inversion")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("ride:std-agent/api@0.1.0")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("ride-api/provider#rpc")), errors.join("\n"));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("checkFrontendArchitecture catches cross-package relative imports, @tauri-apps leak, runtime sdk dep, and dead/mismatched i18n", () => {
  const dir = makeTempDir("ride-arch-fe-");
  try {
    writeFile(dir, "crates/ride-tauri/ui/packages/tokens/package.json", JSON.stringify({ name: "@ride/tokens" }));
    writeFile(
      dir,
      "crates/ride-tauri/ui/packages/sdk/package.json",
      JSON.stringify({ name: "@ride/sdk", dependencies: { "@ride/tokens": "workspace:*" } }),
    );
    writeFile(dir, "crates/ride-tauri/ui/packages/ui/package.json", JSON.stringify({ name: "@ride/ui" }));
    writeFile(dir, "crates/ride-tauri/ui/apps/shell/package.json", JSON.stringify({ name: "@ride/shell" }));
    writeFile(dir, "crates/ride-std/ui/package.json", JSON.stringify({ name: "@ride/std-ui" }));

    writeFile(
      dir,
      "crates/ride-tauri/ui/packages/tokens/src/index.ts",
      "export const seed = '#fff';\n",
    );
    writeFile(
      dir,
      "crates/ride-tauri/ui/apps/shell/src/components/Bad.tsx",
      "import { invoke } from '@tauri-apps/api/core';\nimport { seed } from '../../../../packages/tokens/src/index';\nexport const x = [invoke, seed];\n",
    );
    writeFile(
      dir,
      "crates/ride-tauri/ui/apps/shell/src/i18n/en.json",
      JSON.stringify({ deadKey: "hi", onlyEn: "yo" }),
    );
    writeFile(
      dir,
      "crates/ride-tauri/ui/apps/shell/src/i18n/zh.json",
      JSON.stringify({ deadKey: "嗨" }),
    );
    writeFile(dir, "crates/ride-std/ui/src/i18n/en.json", "{}");
    writeFile(dir, "crates/ride-std/ui/src/i18n/zh.json", "{}");

    const errors = checkFrontendArchitecture(dir, { checkTokensFreshness: false });
    assert.ok(errors.some((e) => e.includes("@ride/sdk must have zero runtime dependencies")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("Unauthorized @tauri-apps import")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("Cross-package relative import")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("missing in zh.json: onlyEn")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("dead i18n key")), errors.join("\n"));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("stripCommentsAndStrings with keepStrings preserves checks after URL and /* string literals", () => {
  const dir = makeTempDir("ride-arch-lexer-");
  try {
    writeFile(dir, "crates/ride-tauri/ui/packages/tokens/package.json", JSON.stringify({ name: "@ride/tokens" }));
    writeFile(dir, "crates/ride-tauri/ui/packages/sdk/package.json", JSON.stringify({ name: "@ride/sdk" }));
    writeFile(dir, "crates/ride-tauri/ui/packages/ui/package.json", JSON.stringify({ name: "@ride/ui" }));
    writeFile(dir, "crates/ride-tauri/ui/apps/shell/package.json", JSON.stringify({ name: "@ride/shell" }));
    writeFile(dir, "crates/ride-std/ui/package.json", JSON.stringify({ name: "@ride/std-ui" }));
    writeFile(dir, "crates/ride-tauri/ui/apps/shell/src/i18n/en.json", "{}");
    writeFile(dir, "crates/ride-tauri/ui/apps/shell/src/i18n/zh.json", "{}");
    writeFile(dir, "crates/ride-std/ui/src/i18n/en.json", "{}");
    writeFile(dir, "crates/ride-std/ui/src/i18n/zh.json", "{}");
    writeFile(
      dir,
      "crates/ride-tauri/ui/apps/shell/src/components/UrlAndBlock.tsx",
      'const u = "https://example.com"; import { invoke } from "@tauri-apps/api/core";\nconst g = "/*";\nimport { open } from "@tauri-apps/plugin-dialog";\nexport const x = [u, g, invoke, open];\n',
    );
    writeFile(
      dir,
      "crates/ride-tauri/ui/apps/shell/src/components/SingleQuotedUrl.tsx",
      "const u = 'https://example.com'; import { save } from '@tauri-apps/plugin-fs';\nconst g = '/*';\nimport { readText } from '@tauri-apps/plugin-clipboard-manager';\nexport const y = [u, g, save, readText];\n",
    );
    const feErrors = checkFrontendArchitecture(dir, { checkTokensFreshness: false });
    assert.ok(
      feErrors.some((e) => e.includes("@tauri-apps/api/core")),
      feErrors.join("\n"),
    );
    assert.ok(
      feErrors.some((e) => e.includes("@tauri-apps/plugin-dialog")),
      feErrors.join("\n"),
    );
    assert.ok(
      feErrors.some((e) => e.includes("@tauri-apps/plugin-fs")),
      feErrors.join("\n"),
    );
    assert.ok(
      feErrors.some((e) => e.includes("@tauri-apps/plugin-clipboard-manager")),
      feErrors.join("\n"),
    );

    writeFile(
      dir,
      "crates/ride-std/core-mod/module.json",
      JSON.stringify({ id: "ghcr.io/sheason2019/ride-std-core", provides: [], dependencies: [] }),
    );
    writeFile(
      dir,
      "crates/ride-std/core-mod/src/lib.rs",
      'fn f() { let _ = "http://x"; let _ = "ghcr.io/sheason2019/ride-api/ext#foo"; let _ = r#"/*"#; let _ = "ghcr.io/sheason2019/ride-api/provider#rpc"; }\n',
    );
    const wasmErrors = checkWasmContracts(dir, ["crates/ride-std/core-mod/module.json"]);
    assert.ok(
      wasmErrors.some((e) => e.includes("ride-api/ext#foo")),
      wasmErrors.join("\n"),
    );
    assert.ok(
      wasmErrors.some((e) => e.includes("ride-api/provider#rpc")),
      wasmErrors.join("\n"),
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
