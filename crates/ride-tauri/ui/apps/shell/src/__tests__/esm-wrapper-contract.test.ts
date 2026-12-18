import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';

function readSource(...segments: string[]): string {
  return fs.readFileSync(path.resolve(import.meta.dirname, ...segments), 'utf8');
}

/** The raw-string body of `const L2_ESM_WRAPPER_JS_BODY` only — never the
 *  whole Rust file, whose own `#[cfg(test)]` marker lists would otherwise
 *  self-match and stay green even if the wrapper lost the implementation. */
function wrapperBody(source: string): string {
  const marker = source.indexOf('L2_ESM_WRAPPER_JS_BODY');
  const bodyStart = source.indexOf('r#"', marker) + 3;
  const bodyEnd = source.indexOf('"#;', bodyStart);
  if (marker < 0 || bodyStart < 3 || bodyEnd < 0) {
    throw new Error('L2_ESM_WRAPPER_JS_BODY not found in mod_scheme.rs');
  }
  return source.slice(bodyStart, bodyEnd);
}

/** One top-level function slice: from its export marker to the given end
 *  marker (or EOF). Host-side code elsewhere in the file must not be able
 *  to satisfy guest-parity assertions. */
function functionSlice(source: string, marker: string, endMarker?: string): string {
  const start = source.indexOf(marker);
  if (start < 0) throw new Error(`${marker} not found`);
  const end = endMarker ? source.indexOf(endMarker, start) : source.length;
  return source.slice(start, end < 0 ? source.length : end);
}

/*
 * Zero-build ESM modules (`mode: "esm"`) get their guest SDK from the inline
 * wrapper in `crates/ride-tauri/src/protocol/mod_scheme.rs`
 * (`L2_ESM_WRAPPER_JS_BODY`), while iframe-mode modules use
 * `@ride/sdk`'s `createSandboxClientSdk` compiled from `sandbox.ts`. The two
 * implementations must expose the same guest surface or ESM modules silently
 * lose features (top bar, chrome-aware insets, dispose cleanup). Assertions
 * run on the sliced bodies only; the Rust side pins the same markers in
 * `mod_scheme.rs` tests. Keep both in step.
 */
describe('esm wrapper / sandbox sdk parity contract', () => {
  const wrapper = wrapperBody(readSource('../../../../../src/protocol/mod_scheme.rs'));
  const sandboxSource = readSource('../../../../packages/sdk/src/sandbox.ts');
  const sandboxGuest = functionSlice(
    sandboxSource,
    'export function createSandboxClientSdk',
    '\nexport { SandboxLruPool',
  );
  // The guest delegates capability naming to requiredCapability; its
  // markers are pinned there, not in the guest body itself.
  const sandboxCapability = functionSlice(
    sandboxSource,
    'export function requiredCapability',
    '\nexport class TopicBroker',
  );
  const insetsBody = functionSlice(
    readSource('../../../../packages/sdk/src/insets.ts'),
    'export function applyRemainingInsets',
  );

  const guestMarkers = [
    'navigation:getState',
    'navigation:openCommandPalette',
    'ride:nav-state',
    'preferences:get',
    'preferences:setTheme',
    'preferences:setLocale',
    'ride:preferences',
    'ride:dispose',
    'chromeTop',
    'keyboardAnimating',
  ];
  const capabilityMarkers = [
    'module_stream:',
    'topic:read:',
    'preferences:setTheme',
    'navigation:openCommandPalette',
  ];
  const insetMarkers = ['--ride-chrome-top', 'data-keyboard-animating'];

  it('createSandboxClientSdk keeps the guest parity surface', () => {
    for (const marker of guestMarkers) {
      expect(sandboxGuest, `createSandboxClientSdk lost \`${marker}\``).toContain(marker);
    }
    for (const marker of capabilityMarkers) {
      expect(sandboxCapability, `requiredCapability lost \`${marker}\``).toContain(marker);
    }
  });

  it('applyRemainingInsets writes the chrome and keyboard markers', () => {
    for (const marker of insetMarkers) {
      expect(insetsBody, `applyRemainingInsets lost \`${marker}\``).toContain(marker);
    }
  });

  it('the inline esm wrapper keeps the same surface', () => {
    for (const marker of [
      ...guestMarkers,
      ...capabilityMarkers,
      ...insetMarkers,
      'openCommandPalette',
      'defaultPrevented',
      "k === 'k'",
    ]) {
      expect(wrapper, `esm wrapper lost \`${marker}\``).toContain(marker);
    }
  });

  it('shortcut sets match (cmd/ctrl+k and cmd/ctrl+, only)', () => {
    expect(wrapper).not.toContain("k === 'b'");
    expect(sandboxGuest).not.toContain("k === 'b'");
  });
});
