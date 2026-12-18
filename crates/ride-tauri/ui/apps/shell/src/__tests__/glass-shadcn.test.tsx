import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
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
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
  Switch,
  Textarea,
  ToastProvider,
  TooltipProvider,
} from '@ride/ui';
import { getThemeTokenSnapshot } from '@ride/tokens';
import { applyThemeTokenSnapshot } from '@ride/sdk';
import { DaemonAppSettingsButton } from '../components/DaemonAppSettingsButton';
import { syncNativeWindowTheme, useTheme } from '../state/useTheme';
import { BundleDialogs } from '../components/BundleDialogs';
import { useBundleManager } from '../modules/settings/useBundleManager';
import type { HostBridge } from '../state/hostBridge';
import type { BundleView, RideModuleSdk } from '@ride/sdk';
import { ModelsApp } from '../../../../../../ride-std/ui/src/models/ModelsApp';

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
      <Switch aria-label="Purge bundle data" checked={enabled} onCheckedChange={setEnabled} />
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
      <Sheet>
        <SheetTrigger render={<Button variant="outline">Open Sheet</Button>} />
        <SheetContent side="left">
          <SheetHeader>
            <SheetTitle>Navigation Drawer</SheetTitle>
          </SheetHeader>
        </SheetContent>
      </Sheet>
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

    const toggle = screen.getByRole('switch', { name: 'Purge bundle data' });
    expect(toggle).toHaveAttribute('aria-checked', 'false');
    await user.click(toggle);
    expect(toggle).toHaveAttribute('aria-checked', 'true');

    await user.click(screen.getByRole('button', { name: 'Open Popover' }));
    expect(screen.getByText('Glass Popover Content')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Open Sheet' }));
    expect(screen.getByText('Navigation Drawer')).toBeInTheDocument();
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
    expect(tokensCss).toContain('--glass-elevated-bg');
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
    expect(glassCss).toContain(':root[data-native-vibrancy="true"]');
    expect(glassCss).toContain('background: transparent !important;');
    expect(glassCss).toContain(':root[data-native-vibrancy="true"] .ride-ambient-canvas');
    expect(glassCss).toContain('linear-gradient(');
    expect(glassCss).toContain('background-color: var(--ride-vibrancy-canvas-tint, transparent);');
    // Vibrancy-tier values now live in the generated tokens.css (single
    // source in generate-tokens.ts), not hand-written in glass.css.
    expect(tokensCss).toContain('--ride-vibrancy-canvas-tint: transparent;');
    expect(tokensCss).toContain('--ride-vibrancy-canvas-tint: rgb(10 14 24 / 0.60);');
    expect(tokensCss).toContain('--glass-pane-vellum-bg: rgb(18 23 36 / 0.48);');
    expect(tokensCss).toContain('--glass-pane-card-bg: rgb(250 251 255 / 0.42);');
    expect(tokensCss).toContain('--glass-pane-amber-bg: rgb(254 238 198 / 0.44);');
    expect(tokensCss).toContain('--glass-pane-rose-bg: rgb(254 226 232 / 0.44);');
    expect(tokensCss).toContain(
      '--glass-pane-card-shadow: 0 10px 32px -8px rgb(15 23 42 / 0.12), 0 2px 8px -2px rgb(15 23 42 / 0.06);',
    );
    expect(tokensCss).toContain('--glass-pane-card-backdrop: blur(28px) saturate(165%);');
    expect(tokensCss).toContain('--glass-pane-card-bg: rgb(22 28 45 / 0.64);');
    expect(tokensCss).toContain('--glass-pane-amber-bg: rgb(72 44 12 / 0.54);');
    expect(tokensCss).toContain('--glass-pane-rose-bg: rgb(78 20 34 / 0.56);');
    expect(tokensCss).toContain(
      '--glass-pane-card-shadow: 0 14px 38px -10px rgb(0 0 0 / 0.48), 0 2px 10px -2px rgb(0 0 0 / 0.28);',
    );
    expect(tokensCss).toContain('--glass-pane-card-backdrop: blur(28px) saturate(160%);');
    expect(tokensCss.match(/--glass-pane-card-bg:\s*rgb\(22 28 45 \/ 0\.64\);/g)).toHaveLength(2);
    expect(tokensCss.match(/--ride-vibrancy-canvas-tint:\s*rgb\(10 14 24 \/ 0\.60\);/g)).toHaveLength(2);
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
    expect(glassCss).toContain('.glass-pane-elevated');
    expect(glassCss).toContain('prefers-reduced-motion: reduce');
    expect(glassCss).not.toContain('.ride-l1-module-host');

    const indexCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../index.css'),
      'utf8',
    );
    expect(indexCss).not.toContain('streamdown/styles.css');
    expect(indexCss).not.toContain('katex/dist/katex.min.css');

    // The 19 glass utilities have one source in @ride/tokens; neither the
    // shell nor the ride-std guest entry may hand-copy a definition.
    const utilitiesCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass-utilities.css'),
      'utf8',
    );
    expect(utilitiesCss).toContain('@utility glass-subtle');
    expect(utilitiesCss).toContain('@utility glass-surface');
    expect(utilitiesCss).toContain('@utility glass-elevated');
    expect(utilitiesCss.match(/@utility glass-/g)).toHaveLength(22);
    expect(indexCss).not.toMatch(/@utility glass-/);
    for (const pane of [
      'canvas',
      'cobalt',
      'sapphire',
      'vellum',
      'card',
      'drawer',
      'mosaic',
      'amber',
      'emerald',
      'amethyst',
      'rose',
      'elevated',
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

    const drawerUtilityMatch = utilitiesCss.match(/@utility glass-pane-drawer\s*\{[^}]+\}/);
    expect(drawerUtilityMatch).not.toBeNull();
    const drawerUtility = drawerUtilityMatch![0];
    expect(drawerUtility).toContain('background-color: var(--glass-pane-drawer-bg);');
    expect(drawerUtility).toContain('border: none;');
    expect(drawerUtility).toContain('box-shadow: var(--glass-pane-card-shadow);');
    expect(drawerUtility).toContain('-webkit-backdrop-filter: var(--glass-pane-drawer-backdrop');
    expect(drawerUtility).toContain('backdrop-filter: var(--glass-pane-drawer-backdrop');
    expect(drawerUtility).not.toContain('saturate');
    expect(drawerUtility).not.toContain('inset 0 1px 0');

    for (const pane of ['card', 'cobalt', 'amber', 'emerald', 'amethyst', 'rose']) {
      const m = utilitiesCss.match(new RegExp(`@utility glass-mosaic-${pane}\\s*\\{[^}]+\\}`));
      expect(m).not.toBeNull();
      expect(m![0]).not.toContain('backdrop-filter');
      expect(m![0]).not.toContain('box-shadow');
      expect(m![0]).not.toContain('border:');
      expect(m![0]).not.toContain('background-image');
    }

    const elevatedUtilityMatch = utilitiesCss.match(/@utility glass-pane-elevated\s*\{[^}]+\}/);
    expect(elevatedUtilityMatch).not.toBeNull();
    expect(elevatedUtilityMatch![0]).toContain('border: none;');
    expect(
      glassCss.match(
        /\.glass-pane-elevated\s*\{\s*background-color:\s*var\(--glass-fallback-bg\)\s*!important;\s*border:\s*1px solid var\(--border\)\s*!important;\s*\}/g,
      ),
    ).toHaveLength(2);
    expect(glassCss).toContain('.glass-mosaic-amethyst');
    expect(glassCss).toContain('.glass-scrim');
    const scrimUtilityMatch = utilitiesCss.match(/@utility glass-scrim\s*\{[^}]+\}/);
    expect(scrimUtilityMatch).not.toBeNull();
    expect(scrimUtilityMatch![0]).toContain('--glass-scrim-bg');
    expect(scrimUtilityMatch![0]).toContain('--glass-backdrop-scrim');

    for (const comp of ['button.tsx', 'IconButton.tsx', 'Segmented.tsx', 'dialog.tsx', 'sheet.tsx']) {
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

    const daemonScreenTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../screens/DaemonScreen.tsx'),
      'utf8',
    );
    expect(daemonScreenTsx).not.toContain('inset_0_1px_0');
  });

  it('emits full shadcn + glass + md-sys tokens in L2 snapshot and applies .dark on target root', () => {
    const darkSnap = getThemeTokenSnapshot('dark');
    for (const key of [
      '--background',
      '--foreground',
      '--primary',
      '--border',
      '--ring',
      '--glass-subtle-bg',
      '--glass-surface-bg',
      '--glass-elevated-bg',
      '--glass-lead-line',
      '--glass-pane-vellum-bg',
      '--glass-pane-card-bg',
      '--glass-pane-card-shadow',
      '--glass-pane-card-backdrop',
      '--glass-pane-card-fallback',
      '--glass-pane-cobalt-bg',
      '--glass-pane-emerald-bg',
      '--glass-pane-amber-bg',
      '--glass-pane-amethyst-bg',
      '--glass-pane-rose-bg',
      '--md-sys-color-surface',
      '--font-mono',
      '--inset-top',
      '--keyboard-height',
    ]) {
      expect(darkSnap[key]).toBeTruthy();
    }

    const fakeRoot = document.createElement('div');
    applyThemeTokenSnapshot({ mode: 'dark', tokens: darkSnap }, fakeRoot);
    expect(fakeRoot.classList.contains('dark')).toBe(true);
    expect(fakeRoot.getAttribute('data-theme')).toBe('dark');
    expect(fakeRoot.style.getPropertyValue('--glass-surface-bg')).toBe(
      darkSnap['--glass-surface-bg'],
    );

    const lightSnap = getThemeTokenSnapshot('light');
    applyThemeTokenSnapshot({ mode: 'light', tokens: lightSnap }, fakeRoot);
    expect(fakeRoot.classList.contains('dark')).toBe(false);
    expect(fakeRoot.getAttribute('data-theme')).toBe('light');
  });

  it('ships native-vibrancy, web-blur and mobile-alpha tiers in the token snapshot', () => {
    const webLight = getThemeTokenSnapshot('light');
    expect(webLight['--glass-pane-card-bg']).toBe('rgb(250 251 255 / 0.72)');
    expect(webLight['--glass-pane-cobalt-bg']).toBe('rgb(209 226 255 / 0.80)');
    expect(webLight['--glass-backdrop-scrim']).toBe('blur(32px)');
    expect(webLight['--glass-scrim-content-blur']).toBe('blur(20px)');
    expect(webLight['--glass-backdrop-enabled']).toBe('1');
    expect(webLight['--glass-backdrop-surface']).toBe('blur(20px) saturate(160%)');
    expect(webLight['--glass-pane-drawer-bg']).toBe('rgb(250 251 255 / 0.92)');
    expect(webLight['--glass-pane-drawer-backdrop']).toBe('blur(18px)');

    const nativeLight = getThemeTokenSnapshot('light', { glassTier: 'native-vibrancy' });
    expect(nativeLight['--glass-pane-card-bg']).toBe('rgb(250 251 255 / 0.42)');
    expect(nativeLight['--glass-pane-drawer-bg']).toBe('rgb(250 251 255 / 0.92)');
    expect(nativeLight['--glass-pane-cobalt-bg']).toBe('rgb(196 218 255 / 0.72)');
    expect(nativeLight['--glass-backdrop-scrim']).toBe('blur(32px)');
    expect(nativeLight['--glass-scrim-content-blur']).toBe('blur(20px)');
    expect(nativeLight['--glass-pane-vellum-bg']).toBe('rgb(252 253 255 / 0.40)');
    expect(nativeLight['--glass-pane-card-backdrop']).toBe('blur(28px) saturate(165%)');
    expect(nativeLight['--glass-backdrop-enabled']).toBe('1');

    const nativeDark = getThemeTokenSnapshot('dark', { nativeVibrancy: true });
    expect(nativeDark['--glass-pane-card-bg']).toBe('rgb(22 28 45 / 0.64)');
    expect(nativeDark['--glass-pane-drawer-bg']).toBe('rgb(20 26 42 / 0.92)');
    expect(nativeDark['--glass-pane-cobalt-bg']).toBe('rgb(34 66 126 / 0.68)');
    expect(nativeDark['--glass-backdrop-scrim']).toBe('blur(32px)');
    expect(nativeDark['--glass-scrim-content-blur']).toBe('blur(20px)');
    expect(nativeDark['--ride-vibrancy-canvas-tint']).toBe('rgb(10 14 24 / 0.60)');
    expect(nativeDark['--glass-pane-card-backdrop']).toBe('blur(28px) saturate(160%)');

    for (const mode of ['light', 'dark'] as const) {
      const mobile = getThemeTokenSnapshot(mode, { glassTier: 'mobile-alpha' });
      expect(mobile['--glass-backdrop-enabled']).toBe('0');
      expect(mobile['--glass-pane-card-backdrop']).toBe('none');
      expect(mobile['--glass-backdrop-surface']).toBe('none');
      expect(mobile['--glass-backdrop-cobalt']).toBe('none');
      expect(mobile['--glass-backdrop-scrim']).toBe('none');
      expect(mobile['--glass-scrim-content-blur']).toBe('none');
      expect(mobile['--glass-backdrop-pane-elevated']).toBe('none');
      expect(mobile['--glass-pane-card-bg']).toBe(getThemeTokenSnapshot(mode)['--glass-pane-card-bg']);
      // The floating drawer is the one surface that keeps a soft plain blur
      // (and its near-opaque theme bg) on the mobile-alpha tier.
      expect(mobile['--glass-pane-drawer-backdrop']).toBe('blur(18px)');
      expect(mobile['--glass-pane-drawer-bg']).toBe(getThemeTokenSnapshot(mode)['--glass-pane-drawer-bg']);
    }

    const fakeRoot = document.createElement('div');
    applyThemeTokenSnapshot(
      { mode: 'light', glassTier: 'mobile-alpha', tokens: getThemeTokenSnapshot('light', { glassTier: 'mobile-alpha' }) },
      fakeRoot,
    );
    expect(fakeRoot.dataset.glassTier).toBe('mobile-alpha');
    expect(fakeRoot.style.getPropertyValue('--glass-pane-card-backdrop')).toBe('none');

    applyThemeTokenSnapshot(
      { mode: 'dark', nativeVibrancy: true, tokens: getThemeTokenSnapshot('dark', { nativeVibrancy: true }) },
      fakeRoot,
    );
    expect(fakeRoot.dataset.glassTier).toBe('native-vibrancy');
    expect(fakeRoot.dataset.nativeVibrancy).toBe('true');
  });

  it('replaces native select in ModelsApp and native checkbox in BundleDialogs with shadcn Select & Switch', async () => {
    await i18n.changeLanguage('en');
    const bridge = {
      prefsLoad: vi.fn(),
      prefsSave: vi.fn(),
      bootStatus: vi.fn(),
      daemonSwitch: vi.fn(),
      daemonForget: vi.fn(),
      bundleInstallUrl: vi.fn(),
      bundleInstallBytes: vi.fn(),
      bundleSetEnabled: vi.fn(),
      bundlesList: vi.fn(),
      syncBundles: vi.fn(),
      subscribeHostEvents: vi.fn(),
      pickBundleArchive: vi.fn(),
      bundleRemove: vi.fn().mockResolvedValue(undefined),
    } as unknown as HostBridge;

    const moduleSdk = {
      ext: {
        http: vi.fn().mockImplementation(async ({ method, path: reqPath }) => {
          if (method === 'GET' && reqPath === '/meta') {
            return {
              status: 200,
              headers: {},
              body: {
                efforts: ['low', 'medium', 'high'],
                api_types: ['anthropic', 'openai-responses'],
                default_api_type: 'anthropic',
              },
            };
          }
          if (method === 'GET' && reqPath === '/config') {
            return {
              status: 200,
              headers: {},
              body: {
                providers: {
                  claude: {
                    apiType: 'anthropic',
                    base_url: 'https://api.anthropic.com',
                    models: { 'claude-4': {} },
                  },
                },
              },
            };
          }
          if (reqPath === '/config/issues') {
            return { status: 200, headers: {}, body: { issues: [] } };
          }
          return { status: 200, headers: {}, body: {} };
        }),
      },
      ui: { toast: vi.fn() },
    } as unknown as RideModuleSdk;

    const demoBundle: BundleView = {
      id: 'local/demo-bundle',
      storage_key: 'local_demo-bundle--000000000000',
      version: '0.1.0',
      enabled: true,
      essential: false,
      order: 1,
      source: { kind: 'binary' },
      installed_at: '2026-12-08T00:00:00Z',
      last_error: null,
    };

    function SwitchDialogWrapper() {
      const mgr = useBundleManager({
        bridge,
        onRefreshBundles: vi.fn().mockResolvedValue(undefined),
      });
      return (
        <>
          <Button onClick={() => mgr.setRemoveTarget(demoBundle)}>OpenRemove</Button>
          <BundleDialogs manager={mgr} />
        </>
      );
    }

    const { container } = render(
      <ToastProvider>
        <ModelsApp sdk={moduleSdk} />
        <SwitchDialogWrapper />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
    });
    expect(container.querySelector('select')).toBeNull();
    expect(screen.getByRole('combobox', { name: 'Protocol' })).toBeInTheDocument();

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

    const listTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/components/List.tsx'),
      'utf8',
    );
    expect(listTsx).toContain('bg-glass-lead-line-subtle');
    expect(listTsx).not.toContain('h-px bg-border');

    for (const rel of ['../screens/DaemonScreen.tsx', '../screens/daemon/DaemonExtensionsSection.tsx']) {
      const src = fs.readFileSync(path.resolve(import.meta.dirname, rel), 'utf8');
      expect(src).toContain('divide-glass-lead-line-subtle');
      expect(src).not.toContain('divide-foreground');
      expect(src).not.toContain('border-t border-foreground');
    }

    const cardTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/components/card.tsx'),
      'utf8',
    );
    expect(cardTsx).not.toContain('bg-card/70');
    expect(cardTsx).not.toMatch(/\boutline(d)?:/);

    const sandboxHostTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../microfrontends/L2SandboxHost.tsx'),
      'utf8',
    );
    expect(sandboxHostTsx).not.toContain('border-border/70');

    const scaffoldTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../layout/ResponsiveScaffold.tsx'),
      'utf8',
    );
    expect(scaffoldTsx).toContain('data-slot="scaffold-main"');
    // Explicit fixed-position containing block: backdrop-filter must not
    // be the only thing keeping the drawer anchored under <main>.
    expect(scaffoldTsx).toContain("contain: 'layout'");
    expect(scaffoldTsx).toContain('glass-pane-vellum');
    expect(scaffoldTsx).toContain('ride-tier2-caustic');
    expect(scaffoldTsx).not.toContain('backgroundImage');
    expect(scaffoldTsx).not.toContain('var(--ride-caustic-cobalt)');

    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    expect(glassCss).toContain('.ride-tier2-caustic');
    expect(glassCss).toContain('var(--ride-caustic-cobalt)');
    expect(glassCss).toContain('var(--ride-caustic-amber)');
    expect(glassCss).toContain('var(--ride-caustic-amethyst)');
    const reducedStart = glassCss.indexOf('@media (prefers-reduced-transparency: reduce)');
    expect(reducedStart).toBeGreaterThanOrEqual(0);
    const reducedEnd = glassCss.indexOf('@media (prefers-reduced-motion: reduce)', reducedStart);
    const reducedBlock = glassCss.slice(reducedStart, reducedEnd > 0 ? reducedEnd : undefined);
    expect(reducedBlock).toContain('.ride-tier2-caustic');
    expect(reducedBlock).toMatch(/\.ride-tier2-caustic\s*\{[^}]*background-image:\s*none\s*!important;/);
  });

  it('renders DaemonAppSettingsButton trigger and popover with borderless glass-pane-card without glass-pane-elevated or outer border', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    render(
      <TooltipProvider>
        <DaemonAppSettingsButton
          theme="dark"
          locale="zh"
          onChangeTheme={vi.fn()}
          onChangeLocale={vi.fn()}
        />
      </TooltipProvider>,
    );

    const btn = screen.getByTestId('daemon-settings-btn');
    expect(btn.className.split(/\s+/)).toContain('bg-glass-control');
    expect(btn.className.split(/\s+/)).toContain('ride-pressable');
    expect(btn.className.split(/\s+/)).not.toContain('glass-pane-card');
    expect(btn.className.split(/\s+/)).not.toContain('glass-pane-elevated');

    await user.click(btn);
    const popover = await screen.findByTestId('daemon-settings-popover');
    const tokens = popover.className.split(/\s+/);
    expect(tokens).toContain('glass-pane-card');
    expect(tokens).toContain('border-0');
    expect(tokens).not.toContain('glass-pane-elevated');
    expect(tokens.some((tok) => /^border($|-(?!0$))/.test(tok))).toBe(false);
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
    expect(composer).not.toContain('glass-pane-elevated');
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
    expect(markdownCss).toContain('[data-streamdown="raw-code-block"]');
    expect(markdownCss).toContain('border: none;');
    expect(markdownCss).toContain('background: transparent;');
    expect(markdownCss).toContain('var(--glass-lead-line');
    expect(markdownCss).toContain('var(--glass-lead-line-subtle');
    expect(markdownCss).toContain('display: table;');
    expect(markdownCss).not.toContain('display: block;');
    expect(markdownCss).toContain('word-break: normal;');
    expect(markdownCss).toContain('white-space: nowrap;');

    const machines = stdSrc('dispatch/MachinesApp.tsx');
    expect(machines).not.toContain('glass-pane-amethyst');
    expect(machines).not.toContain('<Card');
    expect(machines).toContain('glass-pane-mosaic');
    expect(machines).toContain('glass-mosaic-card');

    const models = stdSrc('models/ModelsApp.tsx');
    expect(models).not.toContain('variant="outline"');
    expect(models).not.toContain('glass-pane-amethyst');
    expect(models).not.toContain('<Card');
    expect(models).toContain('glass-pane-mosaic');
    expect(models).toContain('glass-mosaic-card');
    expect(models).toContain('glass-mosaic-rose');
    expect(models).toContain('border-glass-lead-line-subtle');
    expect(models).toContain('bottomInset="keyboard"');

    for (const mode of ['light', 'dark'] as const) {
      expect(getThemeTokenSnapshot(mode)['--glass-lead-line-subtle']).toBeTruthy();
      expect(
        getThemeTokenSnapshot(mode, { glassTier: 'native-vibrancy' })['--glass-lead-line-subtle'],
      ).toBeTruthy();
      expect(
        getThemeTokenSnapshot(mode, { glassTier: 'mobile-alpha' })['--glass-backdrop-enabled'],
      ).toBe('0');
    }
  });

  it('collapses existing model entries by default and expands newly added ones', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const moduleSdk = {
      ext: {
        http: vi.fn().mockImplementation(async ({ path: reqPath }: { path: string }) => {
          if (reqPath === '/meta') {
            return {
              status: 200,
              headers: {},
              body: {
                efforts: ['low', 'medium', 'high'],
                api_types: ['anthropic'],
                default_api_type: 'anthropic',
              },
            };
          }
          if (reqPath === '/config') {
            return {
              status: 200,
              headers: {},
              body: {
                providers: {
                  claude: {
                    apiType: 'anthropic',
                    base_url: 'https://api.anthropic.com',
                    models: {
                      'claude-4': { id: 'claude-upstream', effort: ['high'] },
                    },
                  },
                },
              },
            };
          }
          if (reqPath === '/config/issues') {
            return { status: 200, headers: {}, body: { issues: [] } };
          }
          return { status: 200, headers: {}, body: {} };
        }),
      },
      ui: { toast: vi.fn() },
    } as unknown as RideModuleSdk;

    const { container } = render(
      <ToastProvider>
        <ModelsApp sdk={moduleSdk} />
      </ToastProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
    });
    expect(container.querySelector('.glass-pane-amethyst')).toBeNull();

    const namePlaceholder = 'e.g. gpt-5.4, claude-sonnet-4-5';
    expect(screen.queryByPlaceholderText(namePlaceholder)).toBeNull();

    await user.click(screen.getByRole('button', { name: /expand model claude-4/i }));
    const nameInput = screen.getByPlaceholderText(namePlaceholder) as HTMLInputElement;
    expect(nameInput.value).toBe('claude-4');
    expect(
      (screen.getByPlaceholderText('Defaults to model name') as HTMLInputElement).value,
    ).toBe('claude-upstream');

    await user.click(screen.getByRole('button', { name: /collapse model claude-4/i }));
    expect(screen.queryByPlaceholderText(namePlaceholder)).toBeNull();

    await user.click(screen.getByRole('button', { name: /add model/i }));
    const newNameInput = screen.getByPlaceholderText(namePlaceholder) as HTMLInputElement;
    expect(newNameInput.value).toBe('');
    expect(screen.getAllByPlaceholderText(namePlaceholder)).toHaveLength(1);
  });

  it('uses stained-glass blur and tint transitions instead of scale transforms on buttons, rows, and interactive cards', () => {
    const motionCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/motion.css'),
      'utf8',
    );
    const cardTsx = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/components/card.tsx'),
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
    expect(cardTsx).not.toContain('active:scale');
  });
});
