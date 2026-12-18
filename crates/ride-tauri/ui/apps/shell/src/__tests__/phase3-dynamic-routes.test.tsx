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
    bootStatus: vi.fn().mockResolvedValue({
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
      id: 'local/custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleInstallBytes: vi.fn().mockResolvedValue({
      id: 'local/custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleUpgrade: vi.fn().mockResolvedValue({
      id: 'local/custom-notes',
      version: '0.2.0',
      enabled: true,
      pending: [],
    }),
    bundleSetEnabled: vi.fn().mockResolvedValue({
      id: 'local/custom-notes',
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
  it('returns to the Daemon detail page with zero hardcoded tabs after the last extension is disabled', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const tempModule: SyncedUiModule = {
      id: 'local/temp-mod',
      storage_key: 'local_temp-mod',
      version: '0.1.0',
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

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('top-fab-drawer-trigger')).not.toBeInTheDocument();

    // Command palette omits chat/workspace/new-agent when no legacy engine is active
    await user.keyboard('{Control>}k{/Control}');
    await waitFor(() => {
      expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    });
    const palette = screen.getByTestId('command-palette');
    expect(within(palette).queryByRole('option', { name: 'Chat' })).not.toBeInTheDocument();
    expect(within(palette).queryByRole('option', { name: 'Workspace' })).not.toBeInTheDocument();
    expect(within(palette).queryByRole('option', { name: 'New agent' })).not.toBeInTheDocument();
    expect(within(palette).queryByRole('option', { name: 'Settings' })).not.toBeInTheDocument();
    expect(screen.queryByTestId('command-item-nav:chat')).not.toBeInTheDocument();
    expect(screen.queryByTestId('command-item-nav:workspace')).not.toBeInTheDocument();
    expect(screen.queryByTestId('command-item-action:new-chat')).not.toBeInTheDocument();
    expect(screen.queryByTestId('command-item-nav:settings')).not.toBeInTheDocument();
    await user.keyboard('{Escape}');

    // Disabling the last extension leaves the route unmounted at its current URL:
    // render the 404 screen until the user explicitly returns home.
    act(() => {
      eventCb!({ type: 'ui_modules', data: [] });
    });
    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });
    await user.click(screen.getByTestId('not-found-home-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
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
        id: 'alpha/shared-name',
        storage_key: 'alpha-shared-name',
        version: '0.1.0',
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
        id: 'beta/shared-name',
        storage_key: 'beta-shared-name',
        version: '0.1.0',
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

    // Default election picks beta's is_default:true route (/index) inside uniform L2 iframe
    const betaIframe = await waitFor(() => {
      const el = screen.getByTestId('l2-sandbox-iframe-beta-shared-name') as HTMLIFrameElement;
      expect(el.getAttribute('src')).toBe(
        'ride-mod://beta-shared-name/__ride_l2_esm__.html?v=sha-beta',
      );
      expect(el.getAttribute('sandbox')).toBe('allow-scripts');
      return el;
    });
    const latestSdk = await connectIframe(betaIframe);
    expect(latestSdk.navigation.getSubPath()).toBe('/index');

    // Sidebar ordering by (order, id, path) + secondary settings_tab route
    // exposed both in CommandPalette and in L2 navigationState:
    // 1. Beta Second (order 10), 2. Alpha Main (order 30), 3. Beta Default (order 50), 4. Alpha Prefs
    await user.keyboard('{Control>}k{/Control}');
    const palette1 = await screen.findByTestId('command-palette');
    const navButtons = within(palette1)
      .getAllByRole('option')
      .map((opt) => opt.textContent ?? '')
      .filter((txt) =>
        ['贝塔次页', '阿尔法主页', '贝塔默认页', '阿尔法设置'].some((t) => txt.includes(t)),
      );
    expect(navButtons.map((t) => ['贝塔次页', '阿尔法主页', '贝塔默认页', '阿尔法设置'].find((k) => t.includes(k)))).toEqual([
      '贝塔次页',
      '阿尔法主页',
      '贝塔默认页',
      '阿尔法设置',
    ]);
    await user.keyboard('{Escape}');

    // Navigate to Alpha Main via /m/<encoded-id><route.path> SDK navigation over MessageChannel
    await act(async () => {
      await latestSdk.navigation.navigateApp(`/m/${encodeURIComponent('alpha/shared-name')}/index`);
    });
    await waitFor(() => {
      const el = screen.getByTestId('l2-sandbox-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'ride-mod://alpha-shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // CommandPalette includes dynamic sidebar & settings_tab items
    await user.keyboard('{Control>}k{/Control}');
    await waitFor(() => {
      expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    });
    expect(
      screen.getByTestId('command-item-mod:alpha/shared-name:/index'),
    ).toHaveTextContent('阿尔法主页');
    expect(
      screen.getByTestId('command-item-mod:alpha/shared-name:/prefs'),
    ).toHaveTextContent('阿尔法设置');

    // Selecting dynamic settings_tab item opens that route directly in the main L2 guest host
    await user.click(screen.getByTestId('command-item-mod:alpha/shared-name:/prefs'));
    await waitFor(() => {
      expect(screen.queryByTestId('settings-screen')).not.toBeInTheDocument();
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const el = within(mainHost).getByTestId('l2-sandbox-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'ride-mod://alpha-shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // Navigate back to Alpha Main via CommandPalette so it's the remembered route, then update uiModules keeping alpha/shared-name enabled
    await user.keyboard('{Control>}k{/Control}');
    await user.click(await screen.findByTestId('command-item-mod:alpha/shared-name:/index'));
    await waitFor(() => {
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const el = within(mainHost).getByTestId('l2-sandbox-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'ride-mod://alpha-shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // Re-sync uiModules keeping alpha/shared-name enabled -> remembered route stays on Alpha Main instead of jumping to Beta Default
    act(() => {
      eventCb!({ type: 'ui_modules', data: [...uiModules] });
    });
    await waitFor(() => {
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const el = within(mainHost).getByTestId('l2-sandbox-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'ride-mod://alpha-shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    // Disabling alpha/shared-name puts its current URL in 404 without overwriting the URL;
    // re-enabling it mounts the iframe back in-place, and disabling all modules renders 404 until
    // the user clicks "Back to home".
    act(() => {
      eventCb!({ type: 'ui_modules', data: [uiModules[1]] });
    });
    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });

    act(() => {
      eventCb!({ type: 'ui_modules', data: uiModules });
    });
    await waitFor(() => {
      const mainHost = screen.getByTestId('l2-sandbox-host-main');
      const el = within(mainHost).getByTestId('l2-sandbox-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'ride-mod://alpha-shared-name/__ride_l2_esm__.html?v=sha-alpha',
      );
    });

    act(() => {
      eventCb!({ type: 'ui_modules', data: [] });
    });
    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });
  });

  it('opens generic Stained Glass incompatibility Dialog for any incompatible non-ride-std extension', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bundles: BundleView[] = [
      {
        id: 'local/custom-notes',
        storage_key: 'local_custom-notes',
        version: '0.1.0',
        enabled: true,
        provides: [],
        has_wasm: true,
        has_assets: true,
        essential: false,
        order: 1,
        source: { kind: 'oci', reference: 'ghcr.io/acme/custom-notes', digest: 'sha256:' + '0'.repeat(64), config_digest: 'sha256:' + '0'.repeat(64) },
        installed_at: '2026-12-08T00:00:00Z',
        last_error: 'ABI mismatch: notes-ui targets 0.2.0',
      },
    ];
    const bridge = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'error',
          message: 'local/custom-notes ABI mismatch: host expects 0.1.0',
        },
      }),
      bundlesList: vi.fn().mockResolvedValue(bundles),
      bundleUpgrade: vi.fn().mockResolvedValue({
        id: 'local/custom-notes',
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
      expect(screen.getByTestId('bundle-incompatible-btn-local/custom-notes')).toHaveTextContent(
        'Incompatible',
      );
    });
    expect(screen.queryByTestId('bundle-incompatible-banner-local/custom-notes')).not.toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('bundle-incompatible-btn-local/custom-notes'));
    const dialog = await screen.findByRole('dialog');
    const dialogSurface = dialog.querySelector('[data-slot="dialog-motion"]') as HTMLElement;
    expect(dialogSurface.className).toContain('glass-pane-elevated');
    expect(dialog).toHaveTextContent('local/custom-notes is incompatible');
    expect(dialog).toHaveTextContent('local/custom-notes on this daemon is incompatible with this client');
    expect(within(dialog).getByTestId('daemon-upgrade-bundle-btn')).toHaveTextContent(
      'Upgrade local/custom-notes',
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
      expect(bridge.bundleUpgrade).toHaveBeenCalledWith('local/custom-notes', []);
    });
  });

  it('scopes navigateModule route overrides so switching to another route on the same module keeps its own subPath', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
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

    const multiRouteMod: SyncedUiModule = {
      id: 'ghcr.io/sheason2019/ride-std-workspace',
      storage_key: 'ride-std-workspace',
      version: '0.2.0',
      provides: ['ghcr.io/sheason2019/ride-api/workspace@0.1.0'],
      ui_sha256: 'sha-ws',
      ui: {
        trust: 'sandboxed',
        mode: 'iframe',
        assets: 'ui/workspace',
        entry: 'ui/workspace/index.html',
        capabilities: ['navigation'],
        routes: [
          {
            path: '/workspace',
            title: 'Workspace',
            title_i18n: { zh: '工作区' },
            placement: 'sidebar',
            icon: 'workspace',
            order: 20,
            is_default: true,
          },
          {
            path: '/models',
            title: 'Models',
            title_i18n: { zh: '模型' },
            placement: 'settings_tab',
            icon: 'bot',
            order: 10,
          },
        ],
      },
    };

    const bridge = makeBridge({
      prefsLoad: vi.fn().mockResolvedValue({
        theme: 'light',
        locale: 'zh',
        daemons: [],
        current: '',
        token: '',
      }),
      uiModulesList: vi.fn().mockResolvedValue([multiRouteMod]),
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

    const iframe = await waitFor(() => {
      const el = screen.getByTestId('l2-sandbox-iframe-ride-std-workspace') as HTMLIFrameElement;
      expect(el.getAttribute('src')).toBe(
        'ride-mod://ride-std-workspace/index.html?v=sha-ws',
      );
      return el;
    });

    const sdk = await connectIframe(iframe);
    expect(sdk.navigation.getSubPath()).toBe('/workspace');

    await act(async () => {
      await sdk.navigation.navigateModule(
        'interface:ghcr.io/sheason2019/ride-api/workspace',
        '/models',
        { tab: 'providers' },
      );
    });
    await waitFor(() => {
      expect(sdk.navigation.getSubPath()).toBe('/models');
    });

    await user.keyboard('{Control>}k{/Control}');
    await user.click(
      await screen.findByTestId('command-item-mod:ghcr.io/sheason2019/ride-std-workspace:/workspace'),
    );
    await waitFor(() => {
      expect(sdk.navigation.getSubPath()).toBe('/workspace');
    });
  });
});
