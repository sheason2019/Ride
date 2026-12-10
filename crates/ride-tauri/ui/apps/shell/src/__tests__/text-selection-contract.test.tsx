import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';

function readSource(...segments: string[]): string {
  return fs.readFileSync(path.resolve(import.meta.dirname, ...segments), 'utf8');
}

/*
 * Android WebView long-press on blank shell background used to snap the
 * selection to the nearest selectable text node (e.g. the "ready" status
 * label inside a daemon row button). The contract: the root layer disables
 * selection globally, and only editing/copying surfaces opt back in.
 */
describe('shell text-selection contract (RID-75)', () => {
  const indexCss = readSource('../index.css');

  it('disables selection and the touch callout at the root layer', () => {
    const rootBlock = indexCss.match(/html,\s*body,\s*#root\s*\{[^}]+\}/);
    expect(rootBlock).not.toBeNull();
    expect(rootBlock![0]).toContain('user-select: none;');
    expect(rootBlock![0]).toContain('-webkit-user-select: none;');
    expect(rootBlock![0]).toContain('-webkit-touch-callout: none;');
  });

  it('re-enables selection only for inputs, editable regions, and copyable detail text', () => {
    const selectableBlock = indexCss.match(/input,\s*textarea,[\s\S]*?\{[^}]+\}/);
    expect(selectableBlock).not.toBeNull();
    const selectors = selectableBlock![0].slice(0, selectableBlock![0].indexOf('{'));
    for (const selector of [
      'input',
      'textarea',
      '[contenteditable="true"]',
      '[contenteditable=""]',
      '.select-text',
      '[data-selectable]',
      'pre',
      'code',
      '[role="alert"]',
    ]) {
      expect(selectors).toContain(selector);
    }
    expect(selectableBlock![0]).toContain('user-select: text;');
    expect(selectableBlock![0]).toContain('-webkit-user-select: text;');
  });

  it('marks copyable error and endpoint text as select-text while status labels stay unselectable', () => {
    const daemonScreen = readSource('../screens/DaemonScreen.tsx');
    expect(daemonScreen).toContain('tabular-nums select-text');
    expect(daemonScreen).toContain('dark:text-amber-400 select-text');
    const statusSpan = daemonScreen.match(
      /className="shrink-0 text-\[12px\] text-muted-foreground">\s*\{activeStatusShort\}/,
    );
    expect(statusSpan).not.toBeNull();
    expect(statusSpan![0]).not.toContain('select-text');

    expect(readSource('../screens/daemon/StatusMosaicPane.tsx')).toContain(
      'text-foreground/85 select-text',
    );
    expect(readSource('../modules/settings/BundlesTab.tsx')).toContain(
      'text-destructive select-text',
    );
    expect(readSource('../screens/daemon/DaemonExtensionsSection.tsx')).toContain(
      'text-destructive select-text',
    );
    expect(readSource('../modules/settings/SettingsScreen.tsx')).toContain(
      'text-muted-foreground select-text',
    );
    expect(
      readSource('../../../../packages/ui/src/components/TextField.tsx'),
    ).toContain('text-destructive select-text');
  });

  it('keeps interactive controls on select-none above the root default', () => {
    expect(readSource('../../../../packages/ui/src/components/button.tsx')).toContain(
      'select-none',
    );
    expect(readSource('../../../../packages/ui/src/components/Chip.tsx')).toContain(
      'select-none',
    );
  });
});
