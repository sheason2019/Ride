import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import type {
  BundleView,
  HostEventFrame,
  PrefsSnapshot,
  RideModuleSdk,
  SyncedUiModule,
} from '@ride/sdk';
import { createSandboxClientSdk } from '@ride/sdk';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  const prefs: PrefsSnapshot = {
    theme: 'light',
    locale: 'en',
    daemons: [],
    current: '',
    token: '',
  };
  return {
    prefsLoad: vi.fn().mockResolvedValue(prefs),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({
      name: 'custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleInstallBytes: vi.fn().mockResolvedValue({
      name: 'custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleUpgrade: vi.fn().mockResolvedValue({
      name: 'custom-notes',
      version: '0.2.0',
      enabled: true,
      pending: [],
    }),
    bundleSetEnabled: vi.fn().mockResolvedValue({
      name: 'custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleRemove: vi.fn().mockResolvedValue({}),
    bundlesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleArchive: vi.fn().mockResolvedValue(null),
    moduleExtHttp: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { ok: true } }),
    moduleRpc: vi.fn().mockResolvedValue({ ok: true }),
    ...overrides,
  };
}

describe('Phase 3 decoupled shell & dynamic micro-frontend routes', () => {
  it('falls back to Tier 2 EmptyWorkspaceScreen with zero hardcoded tabs after the last extension is disabled', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const tempModule: SyncedUiModule = {
      bundle: 'temp-bundle',
      version: '0.1.0',
      module: 'temp-mod',
      ui: {
        trust: 'sandboxed',
        mode: 'iframe',
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: '/home',
            title: 'Home',
            placement: 'sidebar',
            order: 10,
            is_default: true,
          },
        ],
      },
    };
    const bridge = makeBridge({
      uiModulesList: vi.fn().mockResolvedValue([tempModule]),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    act(() => {
      eventCb!({ type: 'ui_modules', data: [] });
    });

    await waitFor(() => {
      expect(screen.getByTestId('empty-workspace-screen')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    const drawerPanel = await screen.findByTestId('nav-drawer-panel');
    expect(drawerPanel).not.toHaveTextContent('Chat');
    expect(drawerPanel).not.toHaveTextContent('Workspace');
    expect(drawerPanel).not.toHaveTextContent('New agent');
    expect(drawerPanel).toHaveTextContent('Settings');

    // EmptyWorkspaceScreen uses borderless stained-glass card without inset specular glints
    // Its scroller clips x instead of computing overflow-x to auto, so
    // transient horizontal overflow can never grow a horizontal bar.
    expect(screen.getByTestId('empty-workspace-screen').className).toContain('overflow-x-clip');
    const emptyCard = screen.getByTestId('empty-workspace-screen').firstElementChild as HTMLElement;
    expect(emptyCard.className).toContain('glass-pane-card');
    expect(emptyCard.className).not.toContain('inset_0_1px_0');

    await user.click(screen.getByTestId('nav-drawer-close'));
    const drawerContent = screen.getByTestId('nav-drawer-content');
    await waitFor(() => {
      expect(drawerContent.style.visibility).toBe('hidden');
    });
    expect(drawerPanel).toBeInTheDocument();
    expect(drawerContent).toHaveAttribute('inert');

    // Command palette omits chat/workspace/new-agent when no legacy engine is active
    await user.keyboard('{Control>}k{/Control}');
    await waitFor(() => {
      expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('command-item-nav:chat')).not.toBeInTheDocument();
    expect(screen.queryByTestId('command-item-nav:workspace')).not.toBeInTheDocument();
    expect(screen.queryByTestId('command-item-action:new-chat')).not.toBeInTheDocument();
    expect(screen.getByTestId('command-item-nav:settings')).toBeInTheDocument();
    await user.keyboard('{Escape}');

    // Manage Bundles action opens Settings directly to Bundles without Models tab
    await user.click(screen.getByTestId('empty-workspace-bundles-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('settings-screen')).toBeInTheDocument();
      expect(screen.getByTestId('settings-bundles-tab')).toBeInTheDocument();
    });
    expect(screen.queryByRole('radio', { name: 'Models' })).not.toBeInTheDocument();
  });

  it('dynamically orders Sidebar & SettingsTab routes, resolves title_i18n, elects is_default, handles route collisions, and remembers navigation', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;

    const connectIframe = async (iframe: HTMLIFrameElement): Promise<RideModuleSdk> => {
      const sdkPromise = createSandboxClientSdk();
      Object.defineProperty(iframe, 'contentWindow', {
        configurable: true,
        value: {
          postMessage: (data: unknown, _origin: string, transfer?: Transferable[]) => {
            window.dispatchEvent(
              new MessageEvent('message', {
                data,
                ports: transfer?.[0] ? [transfer[0] as MessagePort] : [],
              }),
            );
          },
        },
      });
      fireEvent.load(iframe);
      return sdkPromise;
    };

    const uiModules: SyncedUiModule[] = [
      {
        bundle: 'alpha-bundle',
        version: '0.1.0',
        module: 'shared-name',
        ui: {
          trust: 'trusted',
          mode: 'esm',
          assets: 'ui',
          entry: 'ui/entry.js',
          capabilities: ['navigation'],
          routes: [
            {
              path: '/index',
              title: 'Alpha Main',
              title_i18n: { zh: '阿尔法主页', en: 'Alpha Main' },
              placement: 'sidebar',
              icon: 'folder',
              order: 30,
              is_default: false,
            },
            {
              path: '/prefs',
              title: 'Alpha Prefs',
              title_i18n: { zh: '阿尔法设置', en: 'Alpha Prefs' },
              placement: 'settings_tab',
              order: 20,
            },
          ],
        },
        ui_sha256: 'sha-alpha',
        cache_dir: null,
      },
      {
        bundle: 'beta-bundle',
        version: '0.1.0',
        module: 'shared-name',
        ui: {
          trust: 'trusted',
          mode: 'esm',
          assets: 'ui',
          entry: 'ui/entry.js',
          capabilities: ['navigation'],
          routes: [
            {
              path: '/index',
              title: 'Beta Default',
              title_i18n: { zh: '贝塔默认页', en: 'Beta Default' },
              placement: 'sidebar',
              icon: 'notes',
              order: 50,
              is_default: true,
            },
            {
              path: '/secondary',
              title: 'Beta Second',
              title_i18n: { zh: '贝塔次页', en: 'Beta Second' },
              placement: 'sidebar',
              icon: 'terminal',
              order: 10,
              is_default: false,
            },
          ],
        },
        ui_sha256: 'sha-beta',
        cache_dir: null,
      },
    ];

    const bridge = makeBridge({
      prefsLoad: vi.fn().mockResolvedValue({
        theme: 'light',
        locale: 'zh',
        daemons: [],
        current: '',
        token: '',
      }),
      uiModulesList: vi.fn().mockResolvedValue(uiModules),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    // Default election picks beta-bundle's is_default:true route (/index) inside uniform L2 iframe
    const betaIframe = await waitFor(() => {
      const el = screen.getByTestId('l2-sandbox-iframe-shared-name') as HTMLIFrameElement;
      expect(el.getAttribute('src')).toBe(
        'ride-mod://beta-bundle/shared-name/__ride_l2_esm__.html?v=sha-beta',
      );
      expect(el.getAttribute('sandbox')).toBe('allow-scripts');
      return el;
    });
    const latestSdk = await connectIframe(betaIframe);
    expect(latestSdk.navigation.getSubPath()).toBe('/index');

    // Sidebar ordering by (order, bundle, module, path):
    // 1. Beta Second (order 10), 2. Alpha Main (order 30), 3. Beta Default (order 50), 4. Settings
    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    const drawerPanel = await screen.findByTestId('nav-drawer-panel');
    const navButtons = within(drawerPanel)
      .getAllByRole('button')
      .filter((btn) =>
        ['贝塔次页', '阿尔法主页', '贝塔默认页', '设置'].includes(btn.textContent ?? ''),
      );
    expect(navButtons.map((b) => b.textContent)).toEqual([
      '贝塔次页',
      '阿尔法主页',
      '贝塔默认页',
      '设置',
    ]);
    expect(drawerPanel).not.toHaveTextContent('对话');
    expect(drawerPanel).not.toHaveTextContent('工作区');

    // Navigate to Alpha Main via /m/<bundle>/<module><route.path> SDK navigation over MessageChannel
    await act(async () => {
      await latestSdk.navigation.navigateApp('/m/alpha-bundle/shared-name/index');
    });
    await waitFor(() => {
      const frames = screen.getAllByTestId('l2-sandbox-iframe-shared-name') as HTMLIFrameElement[];
      const visible = frames.find(
        (f) =>
          f.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active') ===
          'true',
      );
      expect(visible?.getAttribute('src')).toBe(
        'ride-mod://alpha-bundle/shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // CommandPalette includes dynamic sidebar & settings_tab items
    await user.keyboard('{Control>}k{/Control}');
    await waitFor(() => {
      expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    });
    expect(
      screen.getByTestId('command-item-mod:alpha-bundle/shared-name:/index'),
    ).toHaveTextContent('阿尔法主页');
    expect(
      screen.getByTestId('command-item-ext:alpha-bundle/shared-name:/prefs'),
    ).toHaveTextContent('阿尔法设置');

    // Selecting dynamic settings_tab item opens Settings straight to that extension tab in L2 iframe
    await user.click(screen.getByTestId('command-item-ext:alpha-bundle/shared-name:/prefs'));
    await waitFor(() => {
      expect(screen.getByTestId('settings-screen')).toBeInTheDocument();
      const settingsHost = screen.getByTestId('l2-sandbox-host-settings');
      const iframe = within(settingsHost).getByTestId('l2-sandbox-iframe-shared-name');
      expect(iframe.getAttribute('src')).toBe(
        'ride-mod://alpha-bundle/shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // Navigate back to Alpha Main so it's the remembered route, then update uiModules keeping alpha-bundle enabled
    await user.click(
      within(screen.getByTestId('nav-drawer-panel')).getByRole('button', { name: '阿尔法主页' }),
    );
    await waitFor(() => {
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const frames = within(mainHost).getAllByTestId('l2-sandbox-iframe-shared-name') as HTMLIFrameElement[];
      const visible = frames.find(
        (f) =>
          f.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active') ===
          'true',
      );
      expect(visible?.getAttribute('src')).toBe(
        'ride-mod://alpha-bundle/shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // Re-sync uiModules keeping alpha-bundle enabled -> remembered route stays on Alpha Main instead of jumping to Beta Default
    act(() => {
      eventCb!({ type: 'ui_modules', data: [...uiModules] });
    });
    await waitFor(() => {
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const frames = within(mainHost).getAllByTestId('l2-sandbox-iframe-shared-name') as HTMLIFrameElement[];
      const visible = frames.find(
        (f) =>
          f.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active') ===
          'true',
      );
      expect(visible?.getAttribute('src')).toBe(
        'ride-mod://alpha-bundle/shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // Disabling alpha-bundle falls back deterministically to Beta Default (is_default: true)
    act(() => {
      eventCb!({ type: 'ui_modules', data: [uiModules[1]] });
    });
    await waitFor(() => {
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const frames = within(mainHost).getAllByTestId('l2-sandbox-iframe-shared-name') as HTMLIFrameElement[];
      const visible = frames.find(
        (f) =>
          f.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active') ===
          'true',
      );
      expect(visible?.getAttribute('src')).toBe(
        'ride-mod://beta-bundle/shared-name/__ride_l2_esm__.html?v=sha-beta',
      );
    });

    // Disabling all modules falls back to EmptyWorkspaceScreen
    act(() => {
      eventCb!({ type: 'ui_modules', data: [] });
    });
    await waitFor(() => {
      expect(screen.getByTestId('empty-workspace-screen')).toBeInTheDocument();
    });
  });

  it('opens generic Stained Glass incompatibility Dialog for any incompatible non-ride-std extension', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bundles: BundleView[] = [
      {
        name: 'custom-notes',
        version: '0.1.0',
        enabled: true,
        declared: [],
        approved: [],
        pending: [],
        modules: ['notes-ui'],
        essential: false,
        order: 1,
        source: 'github:acme/custom-notes',
        installed_at: '2026-12-08T00:00:00Z',
        last_error: 'ABI mismatch: notes-ui targets 0.2.0',
      },
    ];
    const bridge = makeBridge({
      bootStart: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'error',
          message: 'custom-notes ABI mismatch: host expects 0.1.0',
        },
      }),
      bundlesList: vi.fn().mockResolvedValue(bundles),
      bundleUpgrade: vi.fn().mockResolvedValue({
        name: 'custom-notes',
        version: '0.2.0',
        enabled: true,
        pending: [],
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('daemon-item-__local__')).toHaveTextContent('Update needed');

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('bundle-incompatible-btn-custom-notes')).toHaveTextContent(
        'Incompatible',
      );
    });
    expect(screen.queryByTestId('bundle-incompatible-banner-custom-notes')).not.toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('bundle-incompatible-btn-custom-notes'));
    const dialog = await screen.findByRole('dialog');
    const dialogSurface = dialog.querySelector('[data-slot="dialog-motion"]') as HTMLElement;
    expect(dialogSurface.className).toContain('glass-pane-elevated');
    expect(dialog).toHaveTextContent('custom-notes is incompatible');
    expect(dialog).toHaveTextContent('custom-notes on this daemon is incompatible with this client');
    expect(within(dialog).getByTestId('daemon-upgrade-bundle-btn')).toHaveTextContent(
      'Upgrade custom-notes',
    );
    expect(within(dialog).getByRole('button', { name: 'Retry sync' })).toBeInTheDocument();

    await user.click(within(dialog).getByTestId('daemon-details-toggle'));
    await waitFor(() => {
      expect(within(dialog).getByTestId('daemon-sync-detail')).toHaveTextContent(
        'ABI mismatch: notes-ui targets 0.2.0',
      );
    });

    await user.click(within(dialog).getByTestId('daemon-upgrade-bundle-btn'));
    await waitFor(() => {
      expect(bridge.bundleUpgrade).toHaveBeenCalledWith('custom-notes', []);
    });
  });
});
