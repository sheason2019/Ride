import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import '../i18n';
import i18n from '../i18n';
import {
  Badge,
  Button,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
  Textarea,
  ToastProvider,
  TooltipProvider,
} from '@ride/ui';
import { CentralAppSettingsButton } from '../components/CentralAppSettingsButton';
import { syncNativeWindowTheme, useTheme } from '../state/useTheme';
import { ModuleDialogs } from '../components/ModuleDialogs';
import { useModuleManager } from '../state/useModuleManager';
import type { HostBridge } from '../state/hostBridge';
import type { ModuleView } from '../state/hostTypes';

function GlassComponentsHarness() {
  const [enabled, setEnabled] = useState(false);
  const [protocol, setProtocol] = useState('anthropic');

  return (
    <div>
      <Button variant="glass" size="sm">
        Glass Action
      </Button>
      <Button variant="glass-primary" size="sm">
        Glass Primary
      </Button>
      <Badge variant="glass">v2</Badge>
      <Badge variant="success">Online</Badge>
      <Badge variant="warning">Pending</Badge>
      <Textarea placeholder="Glass textarea" />
      <Switch aria-label="Purge module data" checked={enabled} onCheckedChange={setEnabled} />
      <Select
        value={protocol}
        onValueChange={(v) => {
          if (v) setProtocol(v);
        }}
      >
        <SelectTrigger aria-label="Protocol">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="anthropic">anthropic</SelectItem>
          <SelectItem value="openai-responses">openai-responses</SelectItem>
        </SelectContent>
      </Select>
      <Popover>
        <PopoverTrigger render={<Button variant="outline">Open Popover</Button>} />
        <PopoverContent>Glass Popover Content</PopoverContent>
      </Popover>
    </div>
  );
}

function DarkSyncProbe({ pref }: { pref: 'light' | 'dark' }) {
  useTheme(pref);
  return null;
}

describe('Glassmorphism shadcn/ui components, CSS degradation & L2 token sync', () => {
  it('renders and interacts with owned shadcn glass components', async () => {
    const user = userEvent.setup();
    render(<GlassComponentsHarness />);

    expect(screen.getByRole('button', { name: 'Glass Action' })).toHaveAttribute(
      'data-variant',
      'glass',
    );
    expect(screen.getByRole('button', { name: 'Glass Primary' })).toHaveAttribute(
      'data-variant',
      'glass-primary',
    );

    const toggle = screen.getByRole('switch', { name: 'Purge module data' });
    expect(toggle).toHaveAttribute('aria-checked', 'false');
    await user.click(toggle);
    expect(toggle).toHaveAttribute('aria-checked', 'true');

    await user.click(screen.getByRole('button', { name: 'Open Popover' }));
    expect(screen.getByText('Glass Popover Content')).toBeInTheDocument();
  });

  it('syncs .dark class, localStorage, and verifies root font-size and glass degradation rules', () => {
    const { rerender } = render(<DarkSyncProbe pref="dark" />);
    expect(document.documentElement.classList.contains('dark')).toBe(true);
    expect(localStorage.getItem('ride.theme')).toBe('dark');

    rerender(<DarkSyncProbe pref="light" />);
    expect(document.documentElement.classList.contains('dark')).toBe(false);
    expect(localStorage.getItem('ride.theme')).toBe('light');

    const tokensCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/tokens.css'),
      'utf8',
    );
    expect(tokensCss).toMatch(/html\s*\{[^}]*font-size:\s*100%/);
    expect(tokensCss).toContain('--glass-surface-bg');
    expect(tokensCss).toContain('--glass-overlay-opacity');
    expect(tokensCss).toContain('--glass-overlay-bg');
    expect(tokensCss).toContain('--glass-overlay-backdrop');
    expect(tokensCss).toContain('--glass-overlay-fallback');
    expect(tokensCss).toContain('--popover: var(--glass-overlay-bg);');
    expect(tokensCss).not.toContain('--glass-elevated-bg');
    expect(tokensCss).not.toContain('--glass-pane-drawer-bg');
    expect(tokensCss).toContain('--glass-lead-line');
    expect(tokensCss).not.toContain('--glass-specular');
    expect(tokensCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(tokensCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);
    for (const pane of ['canvas', 'cobalt', 'vellum', 'amber', 'emerald', 'amethyst', 'rose']) {
      expect(tokensCss).toContain(`--glass-pane-${pane}-bg`);
    }
    expect(tokensCss).toContain('--glass-pane-card-bg');
    expect(tokensCss).toContain('--glass-pane-card-shadow');
    expect(tokensCss).toContain('--glass-pane-card-backdrop');
    expect(tokensCss).toContain('--glass-pane-card-fallback');
    expect(tokensCss).toContain('--font-mono:');

    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    expect(glassCss).toContain('.ride-ambient-canvas');
    expect(glassCss).toContain(':root[data-native-vibrancy="true"]:not([data-fullscreen="true"])');
    expect(glassCss).toContain('background: transparent !important;');
    expect(glassCss).toContain(
      ':root[data-native-vibrancy="true"]:not([data-fullscreen="true"]) .ride-ambient-canvas',
    );
    expect(glassCss).toContain('linear-gradient(');
    expect(glassCss).toContain('background-color: var(--ride-vibrancy-canvas-tint, transparent);');
    // Vibrancy-tier values now live in the generated tokens.css (single
    // source in generate-tokens.ts), not hand-written in glass.css.
    expect(tokensCss).toContain('--ride-vibrancy-canvas-tint: rgb(245 248 255 / 0.46);');
    expect(tokensCss).toContain('--ride-vibrancy-canvas-tint: rgb(12 16 26 / 0.44);');
    expect(tokensCss).toContain('--glass-pane-vellum-bg: rgb(18 23 36 / 0.58);');
    expect(tokensCss).toContain('--glass-pane-card-bg: rgb(252 253 255 / 0.68);');
    expect(tokensCss).toContain('--glass-pane-amber-bg: rgb(254 238 198 / 0.58);');
    expect(tokensCss).toContain('--glass-pane-rose-bg: rgb(254 226 232 / 0.58);');
    expect(tokensCss).toContain(
      '--glass-pane-card-shadow: 0 10px 32px -8px rgb(15 23 42 / 0.12), 0 2px 8px -2px rgb(15 23 42 / 0.06);',
    );
    expect(tokensCss).toContain('--glass-pane-card-backdrop: blur(28px) saturate(165%);');
    expect(tokensCss).toContain('--glass-pane-card-bg: rgb(22 28 45 / 0.72);');
    expect(tokensCss).toContain('--glass-pane-amber-bg: rgb(72 44 12 / 0.60);');
    expect(tokensCss).toContain('--glass-pane-rose-bg: rgb(78 20 34 / 0.62);');
    expect(tokensCss).toContain(
      '--glass-pane-card-shadow: 0 14px 38px -10px rgb(0 0 0 / 0.48), 0 2px 10px -2px rgb(0 0 0 / 0.28);',
    );
    expect(tokensCss).toContain('--glass-pane-card-backdrop: blur(28px) saturate(160%);');
    expect(tokensCss.match(/--glass-pane-card-bg:\s*rgb\(22 28 45 \/ 0\.72\);/g)).toHaveLength(2);
    expect(tokensCss.match(/--ride-vibrancy-canvas-tint:\s*rgb\(12 16 26 \/ 0\.44\);/g)).toHaveLength(2);
    expect(tokensCss.match(/--glass-pane-card-backdrop:\s*blur\(28px\) saturate\(160%\);/g)).toHaveLength(2);
    expect(glassCss).not.toContain('--glass-pane-card-bg:');
    expect(glassCss).not.toContain('0 0 0 1px');
    expect(glassCss).not.toContain('--glass-pane-card-border');
    expect(glassCss).not.toContain('--glass-pane-card-highlight');
    expect(glassCss).toContain('@supports not ((backdrop-filter: blur(1px))');
    expect(glassCss).toContain('prefers-reduced-transparency: reduce');
    expect(glassCss).toContain('.glass-pane-vellum');
    expect(glassCss).toContain('.glass-pane-card');
    expect(glassCss).toContain('.glass-pane-mosaic');
    expect(glassCss).toContain('.glass-mosaic-amber');
    expect(glassCss).toContain('.glass-mosaic-rose');
    expect(glassCss).toContain('var(--glass-pane-card-fallback) !important');
    expect(
      glassCss.match(
        /\.glass-pane-card\s*\{\s*background-color:\s*var\(--glass-pane-card-fallback\)\s*!important;\s*border:\s*1px solid var\(--border\)\s*!important;\s*\}/g,
      ),
    ).toHaveLength(2);
    expect(
      glassCss.match(
        /\.glass-pane-mosaic\s*\{\s*background-color:\s*var\(--glass-pane-card-fallback\)\s*!important;\s*border:\s*1px solid var\(--border\)\s*!important;\s*\}/g,
      ),
    ).toHaveLength(2);
    expect(glassCss).toContain('.glass-pane-cobalt');
    expect(glassCss).toContain('.glass-pane-overlay');
    expect(glassCss).not.toContain('.glass-pane-elevated');
    expect(glassCss).not.toContain('.glass-pane-drawer');
    expect(glassCss).toContain('prefers-reduced-motion: reduce');
    expect(glassCss).not.toContain('.ride-l1-module-host');

    const indexCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../index.css'),
      'utf8',
    );
    expect(indexCss).not.toContain('streamdown/styles.css');
    expect(indexCss).not.toContain('katex/dist/katex.min.css');

    // The 20 glass utilities have one source in @ride/tokens; neither the
    // shell nor the ride-std guest entry may hand-copy a definition.
    const utilitiesCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass-utilities.css'),
      'utf8',
    );
    expect(utilitiesCss).toContain('@utility glass-subtle');
    expect(utilitiesCss).toContain('@utility glass-surface');
    expect(utilitiesCss).toContain('@utility glass-pane-overlay');
    expect(utilitiesCss).not.toContain('@utility glass-elevated');
    expect(utilitiesCss).not.toContain('@utility glass-pane-elevated');
    expect(utilitiesCss).not.toContain('@utility glass-pane-drawer');
    expect(utilitiesCss.match(/@utility glass-/g)).toHaveLength(20);
    expect(indexCss).not.toMatch(/@utility glass-/);
    for (const pane of [
      'canvas',
      'cobalt',
      'sapphire',
      'vellum',
      'card',
      'overlay',
      'mosaic',
      'amber',
      'emerald',
      'amethyst',
      'rose',
    ]) {
      expect(utilitiesCss).toContain(`@utility glass-pane-${pane}`);
    }
    for (const pane of ['card', 'cobalt', 'amber', 'emerald', 'amethyst', 'rose']) {
      expect(utilitiesCss).toContain(`@utility glass-mosaic-${pane}`);
    }
    expect(utilitiesCss).toContain('@utility glass-scrim');

    const moduleCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src/styles/module.css'),
      'utf8',
    );
    expect(moduleCss).toContain('streamdown/styles.css');
    expect(moduleCss).toContain('katex/dist/katex.min.css');
    expect(moduleCss).toContain('theme.css');
    expect(moduleCss).not.toMatch(/@utility glass-/);
    expect(moduleCss).not.toContain('inset 0 1px 0');
    expect(moduleCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(moduleCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);
    const cardUtilityMatch = utilitiesCss.match(/@utility glass-pane-card\s*\{[^}]+\}/);
    expect(cardUtilityMatch).not.toBeNull();
    const cardUtility = cardUtilityMatch![0];
    expect(cardUtility).toContain('border: none;');
    expect(cardUtility).toContain('box-shadow: var(--glass-pane-card-shadow);');
    expect(cardUtility).not.toContain('inset 0 1px 0');
    expect(cardUtility).toContain('-webkit-backdrop-filter: var(--glass-pane-card-backdrop');
    expect(cardUtility).toContain('backdrop-filter: var(--glass-pane-card-backdrop');

    const mosaicUtilityMatch = utilitiesCss.match(/@utility glass-pane-mosaic\s*\{[^}]+\}/);
    expect(mosaicUtilityMatch).not.toBeNull();
    const mosaicUtility = mosaicUtilityMatch![0];
    expect(mosaicUtility).toContain('background-color: transparent;');
    expect(mosaicUtility).toContain('border: none;');
    expect(mosaicUtility).toContain('box-shadow: var(--glass-pane-card-shadow);');
    expect(mosaicUtility).toContain('-webkit-backdrop-filter: var(--glass-pane-card-backdrop');
    expect(mosaicUtility).toContain('backdrop-filter: var(--glass-pane-card-backdrop');

    const overlayUtilityMatch = utilitiesCss.match(/@utility glass-pane-overlay\s*\{[^}]+\}/);
    expect(overlayUtilityMatch).not.toBeNull();
    const overlayUtility = overlayUtilityMatch![0];
    expect(overlayUtility).toContain('background-color: var(--glass-overlay-bg);');
    expect(overlayUtility).toContain('border: none;');
    expect(overlayUtility).toContain('box-shadow: var(--glass-overlay-shadow);');
    expect(overlayUtility).toContain('-webkit-backdrop-filter: var(--glass-overlay-backdrop');
    expect(overlayUtility).toContain('backdrop-filter: var(--glass-overlay-backdrop');
    expect(overlayUtility).not.toContain('saturate');
    expect(overlayUtility).not.toContain('inset 0 1px 0');

    for (const pane of ['card', 'cobalt', 'amber', 'emerald', 'amethyst', 'rose']) {
      const m = utilitiesCss.match(new RegExp(`@utility glass-mosaic-${pane}\\s*\\{[^}]+\\}`));
      expect(m).not.toBeNull();
      expect(m![0]).not.toContain('backdrop-filter');
      expect(m![0]).not.toContain('box-shadow');
      expect(m![0]).not.toContain('border:');
      expect(m![0]).not.toContain('background-image');
    }

    expect(
      glassCss.match(
        /\.glass-pane-overlay\s*\{\s*background-color:\s*var\(--glass-overlay-fallback\)\s*!important;\s*border:\s*1px solid var\(--border\)\s*!important;\s*\}/g,
      ),
    ).toHaveLength(2);
    expect(glassCss).toContain('.glass-mosaic-amethyst');
    expect(glassCss).toContain('.glass-scrim');
    const scrimUtilityMatch = utilitiesCss.match(/@utility glass-scrim\s*\{[^}]+\}/);
    expect(scrimUtilityMatch).not.toBeNull();
    expect(scrimUtilityMatch![0]).toContain('--glass-scrim-bg');
    expect(scrimUtilityMatch![0]).toContain('--glass-backdrop-scrim');

    for (const comp of ['button.tsx', 'IconButton.tsx', 'Segmented.tsx', 'dialog.tsx']) {
      const src = fs.readFileSync(
        path.resolve(import.meta.dirname, '../../../../packages/ui/src/components', comp),
        'utf8',
      );
      expect(src).not.toContain('[backdrop-filter:');
    }

    // Global Cathedral Stained Glass rule: zero glossy highlights, specular edges, or tint gradients
    expect(indexCss).not.toContain('inset 0 1px 0');
    expect(indexCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(indexCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);
    expect(utilitiesCss).not.toContain('inset 0 1px 0');
    expect(utilitiesCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(utilitiesCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);
    expect(glassCss).not.toContain('inset 0 1px 0');
    expect(glassCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(glassCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);

    const buttonTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/components/button.tsx'),
      'utf8',
    );
    expect(buttonTsx).not.toContain('border-white/');
    expect(buttonTsx).not.toContain('inset_0_1px_0');

    const centralScreenTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../screens/CentralScreen.tsx'),
      'utf8',
    );
    expect(centralScreenTsx).not.toContain('inset_0_1px_0');
  });

  it('replaces native checkbox in ModuleDialogs with shadcn Switch', async () => {
    await i18n.changeLanguage('en');
    const bridge = {
      stateLoad: vi.fn(),
      statePatch: vi.fn(),
      centralsLoad: vi.fn(),
      bootStatus: vi.fn(),
      centralSwitch: vi.fn(),
      centralForget: vi.fn(),
      moduleInstallUrl: vi.fn(),
      moduleInstallBytes: vi.fn(),
      moduleSetEnabled: vi.fn(),
      modulesList: vi.fn(),
      syncModules: vi.fn(),
      subscribeHostEvents: vi.fn(),
      pickModuleArchive: vi.fn(),
      moduleRemove: vi.fn().mockResolvedValue(undefined),
    } as unknown as HostBridge;

    const demoModule: ModuleView = {
      id: 'local/demo-module',
      storage_key: 'local_demo-module--000000000000',
      version: '0.1.0',
      enabled: true,
      essential: false,
      order: 1,
      source: { kind: 'binary' },
      installed_at: '2026-12-08T00:00:00Z',
      last_error: null,
    };

    function SwitchDialogWrapper() {
      const mgr = useModuleManager({
        bridge,
        onRefreshModules: vi.fn().mockResolvedValue(undefined),
      });
      return (
        <>
          <Button onClick={() => mgr.setRemoveTarget(demoModule)}>OpenRemove</Button>
          <ModuleDialogs manager={mgr} />
        </>
      );
    }

    render(
      <ToastProvider>
        <SwitchDialogWrapper />
      </ToastProvider>,
    );

    await userEvent.click(screen.getByRole('button', { name: 'OpenRemove' }));
    await waitFor(() => {
      const switches = screen.getAllByRole('switch');
      expect(switches[switches.length - 1]).toHaveAttribute('data-slot', 'switch');
    });
    expect(document.querySelector('input[type="checkbox"]:not([aria-hidden="true"])')).toBeNull();
  });

  it('handles native vibrancy init flag and syncNativeWindowTheme safely across environments', async () => {
    const themeInitScript = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../public/theme-init.js'),
      'utf8',
    );
    const win = window as unknown as {
      __RIDE_NATIVE_VIBRANCY__?: boolean;
      __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: unknown) => Promise<unknown> };
    };

    delete win.__RIDE_NATIVE_VIBRANCY__;
    delete win.__TAURI_INTERNALS__;
    delete document.documentElement.dataset.nativeVibrancy;

    // Non-Tauri browser fallback: data-native-vibrancy stays absent and syncNativeWindowTheme is a no-op
    (0, eval)(themeInitScript);
    expect(document.documentElement.dataset.nativeVibrancy).toBeUndefined();
    expect(() => syncNativeWindowTheme('dark')).not.toThrow();

    // Native vibrancy injected by Rust (macOS / Windows Tauri desktop)
    win.__RIDE_NATIVE_VIBRANCY__ = true;
    (0, eval)(themeInitScript);
    expect(document.documentElement.dataset.nativeVibrancy).toBe('true');

    // Mock Tauri invoke and verify window_set_theme is invoked cleanly (and errors are swallowed)
    const invokeSpy = vi.fn().mockResolvedValue(null);
    win.__TAURI_INTERNALS__ = { invoke: invokeSpy };
    syncNativeWindowTheme('light');
    expect(invokeSpy).toHaveBeenCalledWith('window_set_theme', { theme: 'light' }, undefined);

    const rejectingSpy = vi.fn().mockRejectedValue(new Error('unsupported'));
    win.__TAURI_INTERNALS__ = { invoke: rejectingSpy };
    expect(() => syncNativeWindowTheme('system')).not.toThrow();
    await Promise.resolve();

    delete win.__RIDE_NATIVE_VIBRANCY__;
    delete win.__TAURI_INTERNALS__;
    delete document.documentElement.dataset.nativeVibrancy;
  });

  it('uses lead-line seams, borderless slot hosts, corner caustics and legacy outline marking', () => {
    const themeCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/theme.css'),
      'utf8',
    );
    expect(themeCss).toContain('--color-glass-lead-line: var(--glass-lead-line);');
    expect(themeCss).toContain('--color-glass-lead-line-subtle: var(--glass-lead-line-subtle);');

    const glassSectionTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/components/GlassSection.tsx'),
      'utf8',
    );
    expect(glassSectionTsx).toContain('divide-glass-lead-line-subtle');
    expect(glassSectionTsx).not.toContain('bg-card/70');
    expect(glassSectionTsx).not.toMatch(/\boutline(d)?:/);

    for (const rel of ['../screens/CentralScreen.tsx', '../screens/central/CentralExtensionsSection.tsx']) {
      const src = fs.readFileSync(path.resolve(import.meta.dirname, rel), 'utf8');
      expect(src).toContain('GlassSection');
      expect(src).not.toContain('divide-foreground');
      expect(src).not.toContain('border-t border-foreground');
    }

    const moduleFrameTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../components/ModuleFrame.tsx'),
      'utf8',
    );
    expect(moduleFrameTsx).not.toContain('border-border/70');

    const scaffoldTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../layout/ResponsiveScaffold.tsx'),
      'utf8',
    );
    expect(scaffoldTsx).toContain('data-slot="scaffold-main"');
    // Explicit fixed-position containing block: backdrop-filter must not
    // be the only thing keeping the drawer anchored under <main>.
    expect(scaffoldTsx).toContain("contain: 'layout'");
    expect(scaffoldTsx).toContain('bg-transparent');
    expect(scaffoldTsx).not.toContain('glass-pane-vellum');
    expect(scaffoldTsx).not.toContain('ride-tier2-caustic');
    expect(scaffoldTsx).not.toContain('backgroundImage');
    expect(scaffoldTsx).not.toContain('var(--ride-caustic-cobalt)');

    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    expect(glassCss).not.toContain('.ride-tier2-caustic');

    const appTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../App.tsx'),
      'utf8',
    );
    expect(appTsx).toContain('<div aria-hidden="true" className="ride-ambient-canvas" />');
    expect(appTsx).not.toContain('--ride-winui-sheet-base');

    const guestBootstrapTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src/shared/bootstrap.tsx'),
      'utf8',
    );
    expect(guestBootstrapTsx).toContain('isStandalone && <div aria-hidden="true" className="ride-ambient-canvas" />');

    const guestModuleCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src/styles/module.css'),
      'utf8',
    );
    expect(guestModuleCss).toContain('background-color: var(--ride-app-background, transparent);');
  });

  it('renders CentralAppSettingsButton trigger as TopFab and popover with unified borderless glass-pane-overlay', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <CentralAppSettingsButton
          theme="dark"
          locale="zh"
          onChangeTheme={vi.fn()}
          onChangeLocale={vi.fn()}
        />
      </TooltipProvider>,
    );

    const btn = screen.getByTestId('central-settings-btn');
    expect(btn).toHaveAttribute('data-slot', 'top-fab');
    expect(btn.className.split(/\s+/)).toContain('glass-pane-overlay');
    expect(btn.className.split(/\s+/)).toContain('ride-pressable');
    expect(btn.className.split(/\s+/)).not.toContain('glass-pane-card');

    await user.click(btn);
    const popover = await screen.findByTestId('central-settings-popover');
    const tokens = popover.className.split(/\s+/);
    expect(tokens).toContain('glass-pane-overlay');
    expect(tokens.some((tok) => /^border($|-(?!0$))/.test(tok))).toBe(false);
  });

  it('unifies all floating overlays on glass-pane-overlay with no legacy drawer/elevated surface tokens', () => {
    const uiComp = (name: string) =>
      fs.readFileSync(
        path.resolve(import.meta.dirname, '../../../../packages/ui/src/components', name),
        'utf8',
      );
    for (const comp of [
      'dropdown-menu.tsx',
      'popover.tsx',
      'select.tsx',
      'dialog.tsx',
      'MorphDrawer.tsx',
      'TopFab.tsx',
      'Toast.tsx',
      'tooltip.tsx',
      'ImageLightbox.tsx',
    ]) {
      expect(uiComp(comp)).toContain('glass-pane-overlay');
    }
    expect(uiComp('popover.tsx')).not.toContain('surface');

    const composerTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src/chat/Composer.tsx'),
      'utf8',
    );
    expect(composerTsx).toContain('glass-pane-overlay');

    const bannedOverlayPattern =
      /\bglass-pane-(?:drawer|elevated)\b|\bglass-elevated\b|--glass-(?:pane-drawer|elevated)\b|\bsurface=["']drawer["']/;
    const scanRoots = [
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src'),
      path.resolve(import.meta.dirname, '..'),
      path.resolve(import.meta.dirname, '../../../../packages/ui/src'),
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src'),
    ];
    const walkSource = (dir: string): string[] => {
      const out: string[] = [];
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        if (entry.name === '__tests__' || entry.name === 'node_modules') continue;
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) out.push(...walkSource(full));
        else if (/\.(?:ts|tsx|css)$/.test(entry.name)) out.push(full);
      }
      return out;
    };
    const legacyHits: string[] = [];
    for (const root of scanRoots) {
      for (const file of walkSource(root)) {
        const lines = fs.readFileSync(file, 'utf8').split(/\r?\n/);
        lines.forEach((line, idx) => {
          if (bannedOverlayPattern.test(line)) {
            legacyHits.push(`${path.relative(root, file)}:${idx + 1}: ${line.trim()}`);
          }
        });
      }
    }
    expect(legacyHits).toEqual([]);
  });

  it('keeps ride-std chat, machines and models on borderless mosaic seams (stage 2)', () => {
    const stdSrc = (rel: string) =>
      fs.readFileSync(
        path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src', rel),
        'utf8',
      );

    const toolGroup = stdSrc('chat/ToolActivityGroup.tsx');
    expect(toolGroup).not.toContain('border-border');
    expect(toolGroup).not.toContain('md-sys-color-surface-container');
    // Flat TUI-style tool calls: no mosaic cards, backdrop passes, or box-shadow wrappers inside chat rows.
    expect(toolGroup).not.toContain('backdrop-filter');
    expect(toolGroup).not.toMatch(/glass-pane-card[\s'"]/);
    expect(toolGroup).not.toContain('glass-pane-mosaic');
    expect(toolGroup).not.toContain('glass-mosaic-card');
    expect(toolGroup).not.toContain('glass-mosaic-cobalt');
    expect(toolGroup).not.toContain('glass-mosaic-rose');
    expect(toolGroup).not.toContain('boxShadow');
    expect(toolGroup).toContain('border-glass-lead-line-subtle');

    const chatRow = stdSrc('chat/ChatRow.tsx');
    expect(chatRow).not.toContain('border-primary/15');
    expect(chatRow).not.toContain("background: 'var(--md-sys-color-secondary-container)'");
    expect(chatRow).not.toContain('border-border');
    expect(chatRow).toContain('glass-mosaic-cobalt');

    const composer = stdSrc('chat/Composer.tsx');
    expect(composer).toContain('glass-pane-overlay');
    expect(composer).toContain('glass-pane-card');

    const queuedCard = stdSrc('chat/QueuedMessagesCard.tsx');
    expect(queuedCard).toContain('glass-pane-card');
    expect(queuedCard).toContain('line-clamp-2');

    const chatApp = stdSrc('chat/ChatApp.tsx');
    expect(chatApp).not.toContain('glass-pane-vellum');
    expect(chatApp).not.toContain('glass-pane-amber');
    expect(chatApp).not.toContain('glass-pane-card');
    expect(chatApp).toContain('chat-composer-dock');
    expect(chatApp).toContain('h-full min-h-0 flex-1 flex-col');
    expect(chatApp).not.toContain('glass-mosaic-amber');
    expect(chatApp).toContain('bottomInset="keyboard"');

    const moduleCss = stdSrc('styles/module.css');
    expect(moduleCss).toContain('@source "..";');
    expect(moduleCss).not.toContain('@source "../src";');

    const markdownBody = stdSrc('chat/MarkdownBody.tsx');
    expect(markdownBody).toContain('lineNumbers={false}');

    const markdownCss = stdSrc('styles/markdown.css');
    expect(markdownCss).not.toContain('1px solid var(--border)');
    expect(markdownCss).not.toMatch(/backdrop-filter\s*:/);
    expect(markdownCss).toContain('[data-streamdown="code-block-body"]');
    expect(markdownCss).toContain('[data-streamdown="code-block-actions"]');
    expect(markdownCss).toContain('[data-streamdown="code-block"][data-language=""] [data-streamdown="code-block-actions"]');
    expect(markdownCss).toContain('border: 1px solid var(--glass-lead-line);');
    expect(markdownCss).toContain('rgb(255 255 255 / 0.96)');
    expect(markdownCss).toContain('width: max-content;');
    expect(markdownCss).toContain('[data-streamdown="raw-code-block"]');
    expect(markdownCss).toContain('border: none;');
    expect(markdownCss).toContain('background: transparent;');
    expect(markdownCss).toContain('var(--glass-lead-line');
    expect(markdownCss).toContain('var(--glass-lead-line-subtle');
    expect(markdownCss).toContain('display: table;');
    expect(markdownCss).not.toContain('display: block;');
    expect(markdownCss).toContain('word-break: normal;');
    expect(markdownCss).toContain('white-space: nowrap;');

    const configView = stdSrc('config/ModuleConfigView.tsx');
    const configForm = stdSrc('config/ConfigSchemaForm.tsx');
    for (const src of [configView, configForm]) {
      expect(src).not.toContain('variant="outline"');
      expect(src).not.toContain('glass-pane-amethyst');
      expect(src).not.toContain('<Card');
      expect(src).not.toContain('border-dashed');
      expect(src).not.toContain('bg-foreground/[0.02]');
      expect(src).toContain('GlassSection');
    }
    expect(configView).toContain('GlassOutlineNav');
    expect(configView).not.toContain('glass-pane-mosaic');
    expect(configView).toContain('glass-mosaic-rose');
    expect(configView).toContain('bottomInset="keyboard"');
    expect(configForm).toContain('border-glass-lead-line-subtle');

    // Repo-wide UI guideline anti-pattern guard across all production TSX files.
    const bannedUiPattern =
      /\bborder-(?:dashed|dotted)\b|<hr[\s/>]|\b(?:border|divide)-border(?:\b|\/)|(?<![:\-])bg-foreground\/\[0\.0[1-9]\]|\bvariant=["']outline(?:d)?["']/;
    const scanRoots = [
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src'),
      path.resolve(import.meta.dirname, '..'),
    ];
    const walkTsx = (dir: string): string[] => {
      const out: string[] = [];
      for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
        if (entry.name === '__tests__' || entry.name === 'node_modules') continue;
        const full = path.join(dir, entry.name);
        if (entry.isDirectory()) out.push(...walkTsx(full));
        else if (entry.name.endsWith('.tsx')) out.push(full);
      }
      return out;
    };
    const uiViolations: string[] = [];
    for (const root of scanRoots) {
      for (const file of walkTsx(root)) {
        const lines = fs.readFileSync(file, 'utf8').split(/\r?\n/);
        lines.forEach((line, idx) => {
          const candidate = /ui-guideline-allow:\s*dropzone/.test(line)
            ? line.replace(/\bborder-(?:dashed|dotted)\b/g, '')
            : line;
          if (bannedUiPattern.test(candidate)) {
            uiViolations.push(`${path.relative(scanRoots[0], file)}:${idx + 1}: ${line.trim()}`);
          }
        });
      }
    }
    expect(uiViolations).toEqual([]);
  });

  it('uses stained-glass blur and tint transitions instead of scale transforms on buttons, rows, and interactive cards', () => {
    const motionCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/motion.css'),
      'utf8',
    );
    const glassSectionTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/components/GlassSection.tsx'),
      'utf8',
    );

    const pulseIdx = motionCss.indexOf('@keyframes ride-status-pulse');
    expect(pulseIdx).toBeGreaterThan(0);
    const interactiveCss = motionCss.slice(0, pulseIdx);
    expect(interactiveCss).not.toMatch(/scale\(/);
    expect(interactiveCss).not.toContain('press-scale-row');
    expect(interactiveCss).not.toContain('box-shadow');
    expect(motionCss).not.toContain('control-hover-shadow');
    expect(interactiveCss).not.toContain('--glass-backdrop-control-hover');
    expect(interactiveCss).toContain('--glass-pane-card-hover-backdrop');
    expect(interactiveCss).toContain('--glass-pane-card-active-backdrop');
    expect(interactiveCss).toContain('--glass-row-hover-bg');
    expect(interactiveCss).toContain('--glass-row-active-bg');
    expect(glassSectionTsx).not.toContain('active:scale');
  });
});
