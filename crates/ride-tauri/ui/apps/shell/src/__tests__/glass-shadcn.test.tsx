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
} from '@ride/ui';
import { getThemeTokenSnapshot } from '@ride/tokens';
import { applyThemeTokenSnapshot } from '@ride/sdk';
import { useTheme } from '../state/useTheme';
import { ModelsTab } from '../modules/settings/ModelsTab';
import { BundlesTab } from '../modules/settings/BundlesTab';
import type { HostBridge } from '../state/hostBridge';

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
    expect(tokensCss).toContain('--md-sys-typescale-mono-font: var(--md-ref-typeface-mono);');

    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    expect(glassCss).toContain('.ride-ambient-canvas');
    expect(glassCss).toContain('@supports not ((backdrop-filter: blur(1px))');
    expect(glassCss).toContain('prefers-reduced-transparency: reduce');
    expect(glassCss).toContain('prefers-reduced-motion: reduce');
    expect(glassCss).toContain('.ride-l1-module-host');

    const indexCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../index.css'),
      'utf8',
    );
    expect(indexCss).toContain('@import "streamdown/styles.css";');
    expect(indexCss).toContain('@import "katex/dist/katex.min.css";');
    expect(indexCss).toContain('@utility glass-subtle');
    expect(indexCss).toContain('@utility glass-surface');
    expect(indexCss).toContain('@utility glass-elevated');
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

  it('replaces native select in ModelsTab and native checkbox in BundlesTab with shadcn Select & Switch', async () => {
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
      meta: vi.fn().mockResolvedValue({
        efforts: ['low', 'medium', 'high'],
        api_types: ['anthropic', 'openai-responses'],
        default_api_type: 'anthropic',
      }),
      getConfig: vi.fn().mockResolvedValue({
        providers: {
          claude: {
            apiType: 'anthropic',
            base_url: 'https://api.anthropic.com',
            models: { 'claude-4': {} },
          },
        },
      }),
      configIssues: vi.fn().mockResolvedValue([]),
      bundleRemove: vi.fn().mockResolvedValue(undefined),
    } as unknown as HostBridge;

    const { container } = render(
      <ToastProvider>
        <ModelsTab bridge={bridge} />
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
});
