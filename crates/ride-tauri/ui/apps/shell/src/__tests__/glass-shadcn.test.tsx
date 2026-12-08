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
  Input,
  Popover,
  PopoverContent,
  PopoverTrigger,
  ScrollArea,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Separator,
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
  Switch,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Textarea,
  ToastProvider,
  TooltipProvider,
} from '@ride/ui';
import { getThemeTokenSnapshot } from '@ride/tokens';
import { applyThemeTokenSnapshot } from '@ride/sdk';
import { DaemonAppSettingsButton } from '../components/DaemonAppSettingsButton';
import { syncNativeWindowTheme, useTheme } from '../state/useTheme';
import { BundlesTab } from '../modules/settings/BundlesTab';
import type { HostBridge } from '../state/hostBridge';
import type { RideModuleSdk } from '@ride/sdk';
import { ModelsApp } from '../../../../../../ride-std/ui/src/models/ModelsApp';

function GlassComponentsHarness() {
  const [tab, setTab] = useState('one');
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
      <Input placeholder="Glass input" />
      <Textarea placeholder="Glass textarea" />
      <Separator />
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
      <Tabs value={tab} onValueChange={setTab}>
        <TabsList>
          <TabsTrigger value="one">Tab One</TabsTrigger>
          <TabsTrigger value="two">Tab Two</TabsTrigger>
        </TabsList>
        <TabsContent value="one">Panel One</TabsContent>
        <TabsContent value="two">Panel Two</TabsContent>
      </Tabs>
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
      <ScrollArea className="h-16">
        <div>Scrollable body</div>
      </ScrollArea>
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

    await user.click(screen.getByRole('tab', { name: 'Tab Two' }));
    expect(screen.getByText('Panel Two')).toBeInTheDocument();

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
    expect(tokensCss).toContain('--md-sys-typescale-mono-font: var(--md-ref-typeface-mono);');

    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    expect(glassCss).toContain('.ride-ambient-canvas');
    expect(glassCss).toContain(':root[data-native-vibrancy="true"]');
    expect(glassCss).toContain('background: transparent !important;');
    expect(glassCss).toContain(':root[data-native-vibrancy="true"] .ride-ambient-canvas');
    expect(glassCss).toContain('linear-gradient(');
    expect(glassCss).toContain('--glass-pane-vellum-bg: rgb(18 22 34 / 0.28);');
    expect(glassCss).toContain('--glass-pane-card-bg: rgb(250 251 255 / 0.42);');
    expect(glassCss).toContain('--glass-pane-amber-bg: rgb(254 238 198 / 0.44);');
    expect(glassCss).toContain('--glass-pane-rose-bg: rgb(254 226 232 / 0.44);');
    expect(glassCss).toContain(
      '--glass-pane-card-shadow: 0 10px 32px -8px rgb(15 23 42 / 0.12), 0 2px 8px -2px rgb(15 23 42 / 0.06);',
    );
    expect(glassCss).toContain('--glass-pane-card-backdrop: blur(28px) saturate(165%);');
    expect(glassCss).toContain('--glass-pane-card-bg: rgb(24 30 48 / 0.40);');
    expect(glassCss).toContain('--glass-pane-amber-bg: rgb(72 44 12 / 0.42);');
    expect(glassCss).toContain('--glass-pane-rose-bg: rgb(78 20 34 / 0.44);');
    expect(glassCss).toContain(
      '--glass-pane-card-shadow: 0 14px 38px -10px rgb(0 0 0 / 0.48), 0 2px 10px -2px rgb(0 0 0 / 0.28);',
    );
    expect(glassCss).toContain('--glass-pane-card-backdrop: blur(28px) saturate(160%);');
    expect(glassCss.match(/--glass-pane-card-bg:\s*rgb\(24 30 48 \/ 0\.40\);/g)).toHaveLength(2);
    expect(glassCss.match(/--glass-pane-card-backdrop:\s*blur\(28px\) saturate\(160%\);/g)).toHaveLength(2);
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
    expect(glassCss).toContain('.ride-l1-module-host');

    const indexCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../index.css'),
      'utf8',
    );
    expect(indexCss).not.toContain('streamdown/styles.css');
    expect(indexCss).not.toContain('katex/dist/katex.min.css');
    expect(indexCss).toContain('@utility glass-subtle');
    expect(indexCss).toContain('@utility glass-surface');
    expect(indexCss).toContain('@utility glass-elevated');

    const moduleCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../../../ride-std/ui/src/styles/module.css'),
      'utf8',
    );
    expect(moduleCss).toContain('streamdown/styles.css');
    expect(moduleCss).toContain('katex/dist/katex.min.css');
    expect(moduleCss).not.toContain('inset 0 1px 0');
    expect(moduleCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(moduleCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);
    for (const pane of [
      'canvas',
      'cobalt',
      'sapphire',
      'vellum',
      'card',
      'mosaic',
      'amber',
      'emerald',
      'amethyst',
      'rose',
      'elevated',
    ]) {
      expect(indexCss).toContain(`@utility glass-pane-${pane}`);
    }
    const cardUtilityMatch = indexCss.match(/@utility glass-pane-card\s*\{[^}]+\}/);
    expect(cardUtilityMatch).not.toBeNull();
    const cardUtility = cardUtilityMatch![0];
    expect(cardUtility).toContain('border: none;');
    expect(cardUtility).toContain('box-shadow: var(--glass-pane-card-shadow);');
    expect(cardUtility).not.toContain('inset 0 1px 0');
    expect(cardUtility).toContain('-webkit-backdrop-filter: var(--glass-pane-card-backdrop');
    expect(cardUtility).toContain('backdrop-filter: var(--glass-pane-card-backdrop');

    const mosaicUtilityMatch = indexCss.match(/@utility glass-pane-mosaic\s*\{[^}]+\}/);
    expect(mosaicUtilityMatch).not.toBeNull();
    const mosaicUtility = mosaicUtilityMatch![0];
    expect(mosaicUtility).toContain('background-color: transparent;');
    expect(mosaicUtility).toContain('border: none;');
    expect(mosaicUtility).toContain('box-shadow: var(--glass-pane-card-shadow);');
    expect(mosaicUtility).toContain('-webkit-backdrop-filter: var(--glass-pane-card-backdrop');
    expect(mosaicUtility).toContain('backdrop-filter: var(--glass-pane-card-backdrop');

    for (const pane of ['card', 'cobalt', 'amber', 'emerald', 'rose']) {
      const m = indexCss.match(new RegExp(`@utility glass-mosaic-${pane}\\s*\\{[^}]+\\}`));
      expect(m).not.toBeNull();
      expect(m![0]).not.toContain('backdrop-filter');
      expect(m![0]).not.toContain('box-shadow');
      expect(m![0]).not.toContain('border:');
      expect(m![0]).not.toContain('background-image');
    }

    // Global Cathedral Stained Glass rule: zero glossy highlights, specular edges, or tint gradients
    expect(indexCss).not.toContain('inset 0 1px 0');
    expect(indexCss).not.toMatch(/--glass-[a-z-]+-highlight/);
    expect(indexCss).not.toMatch(/--glass-pane-[a-z-]+-tint/);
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
      '--md-sys-typescale-mono-font',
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

  it('replaces native select in ModelsApp and native checkbox in BundlesTab with shadcn Select & Switch', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      prefsLoad: vi.fn(),
      prefsSave: vi.fn(),
      bootStart: vi.fn(),
      daemonSwitch: vi.fn(),
      daemonForget: vi.fn(),
      bundleInstallUrl: vi.fn(),
      bundleInstallBytes: vi.fn(),
      bundleSetEnabled: vi.fn(),
      bundlesList: vi.fn(),
      syncBundles: vi.fn(),
      subscribeHostEvents: vi.fn(),
      pickBundleZip: vi.fn(),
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

    const { container } = render(
      <ToastProvider>
        <ModelsApp sdk={moduleSdk} />
        <BundlesTab
          bridge={bridge}
          bundles={[
            {
              name: 'demo-bundle',
              version: '0.1.0',
              enabled: true,
              declared: [],
              approved: [],
              pending: [],
              modules: ['demo'],
              essential: false,
              order: 1,
              source: 'builtin',
              installed_at: '2026-12-08T00:00:00Z',
              last_error: null,
            },
          ]}
          uiModules={[]}
          onRefreshBundles={vi.fn().mockResolvedValue(undefined)}
        />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
    });
    expect(container.querySelector('select')).toBeNull();
    expect(screen.getByRole('combobox', { name: 'Protocol' })).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'Remove' }));
    await waitFor(() => {
      expect(screen.getByRole('switch')).toHaveAttribute('data-slot', 'switch');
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
    expect(btn.className.split(/\s+/)).toContain('glass-pane-card');
    expect(btn.className.split(/\s+/)).not.toContain('glass-pane-elevated');

    await user.click(btn);
    const popover = await screen.findByTestId('daemon-settings-popover');
    const tokens = popover.className.split(/\s+/);
    expect(tokens).toContain('glass-pane-card');
    expect(tokens).toContain('border-0');
    expect(tokens).not.toContain('glass-pane-elevated');
    expect(tokens.some((tok) => /^border($|-(?!0$))/.test(tok))).toBe(false);
  });
});
