import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import {
  bindChildFrameHashSync,
  createSandboxClientSdk,
  type RideModuleSdk,
} from '@ride/sdk';
import type {
  BootStatus,
  ModuleView,
  HostEventFrame,
  SyncedUiModule,
} from '../state/hostTypes';

function deferred<T>() {
  let resolve!: (val: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makePersistedBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({
      id: 'local/demo',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    moduleInstallBytes: vi.fn().mockResolvedValue({
      id: 'local/demo',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    moduleSetEnabled: vi.fn().mockResolvedValue({
      id: 'local/demo',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    modulesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncModules: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

async function connectGuestIframe(iframe: HTMLIFrameElement): Promise<RideModuleSdk> {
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
}

describe('HashRouter persistence and two-way L2 subPath synchronization', () => {
  it('restores deep workspace routes across reload without flashing the Daemon screen during async boot hydration', async () => {
    await i18n.changeLanguage('en');
    const providerMod: SyncedUiModule = {
      id: 'ghcr.io/example/demo-provider',
      storage_key: 'demo-provider--abc123',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: '/models',
            title: 'Models',
            placement: 'sidebar',
            order: 20,
          },
        ],
      },
      ui_sha256: 'sha-provider',
      assets_base_url: 'http://127.0.0.1:17433/mods/ticket-test/demo-mod',
    };

    const bootDef = deferred<BootStatus>();
    const uiDef = deferred<SyncedUiModule[]>();
    const bridge = makePersistedBridge({
      bootStatus: vi.fn().mockReturnValue(bootDef.promise),
      uiModulesList: vi.fn().mockReturnValue(uiDef.promise),
    });

    window.location.hash = '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai';
    render(<App bridge={bridge} />);

    // Before routes finish mounting, 404 renders at the exact target URL instead of pushing back to /daemon.
    expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    expect(window.location.hash).toBe(
      '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai',
    );

    await act(async () => {
      bootDef.resolve({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    });

    // Still waiting on uiModulesList: stay on 404 at the preserved URL.
    expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    expect(window.location.hash).toBe(
      '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai',
    );

    await act(async () => {
      uiDef.resolve([providerMod]);
    });

    // Once mounted, the 404 page transitions in-place into the live module iframe.
    const iframe = (await screen.findByTestId(
      'l2-sandbox-iframe-demo-provider--abc123',
    )) as HTMLIFrameElement;
    await waitFor(() => {
      expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    });
    const sdk = await connectGuestIframe(iframe);
    expect(sdk.navigation.getSubPath()).toBe('/models?filter=openai');
    expect(window.location.hash).toBe(
      '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai',
    );
  });

  it('restores Tier-1 daemon detail and module detail routes on reload and unwinds via back clicks', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const modules: ModuleView[] = [
      {
        id: 'local/demo-module',
        storage_key: 'local_demo-module',
        version: '0.1.0',
        enabled: true,
        explicit: true,
        pending_permissions: [],
        approved_permissions: [],
        essential: false,
        order: 10,
        source: { kind: 'local' },
        installed_at: '2026-12-09T00:00:00Z',
        last_error: null,
      },
    ];
    const bridge = makePersistedBridge({
      modulesList: vi.fn().mockResolvedValue(modules),
    });

    window.location.hash = '#/daemon/modules/local%2Fdemo-module';
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('module-detail-view')).toHaveTextContent('local/demo-module');

    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/daemon/detail');

    await user.click(screen.getByTestId('daemon-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/daemon');
  });

  it('synchronizes L2 pushSubPath to the Host Hash URL without remounting and pushes popstate changes back to the guest', async () => {
    await i18n.changeLanguage('en');
    const mod: SyncedUiModule = {
      id: 'local/workspace-app',
      storage_key: 'local_workspace-app',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: '/threads',
            title: 'Threads',
            placement: 'sidebar',
            order: 10,
            is_default: true,
          },
        ],
      },
      ui_sha256: 'sha-threads',
      assets_base_url: 'http://127.0.0.1:17433/mods/ticket-test/demo-mod',
    };
    const bridge = makePersistedBridge({
      uiModulesList: vi.fn().mockResolvedValue([mod]),
    });

    window.location.hash = '#/m/local%2Fworkspace-app/threads';
    render(<App bridge={bridge} />);

    const iframe = (await screen.findByTestId(
      'l2-sandbox-iframe-local_workspace-app',
    )) as HTMLIFrameElement;
    const sdk = await connectGuestIframe(iframe);
    const subSpy = vi.fn();
    const unsub = sdk.navigation.subscribeSubPath?.(subSpy);

    expect(sdk.navigation.getSubPath()).toBe('/threads');

    act(() => {
      sdk.navigation.pushSubPath('/threads/abc?tab=files');
    });

    await waitFor(() => {
      expect(window.location.hash).toBe('#/m/local%2Fworkspace-app/threads/abc?tab=files');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-local_workspace-app')).toBe(iframe);

    subSpy.mockClear();

    act(() => {
      window.location.hash = '#/m/local%2Fworkspace-app/threads';
      window.dispatchEvent(new PopStateEvent('popstate'));
    });

    await waitFor(() => {
      expect(sdk.navigation.getSubPath()).toBe('/threads');
      expect(subSpy).toHaveBeenCalledWith('/threads');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-local_workspace-app')).toBe(iframe);
    unsub?.();
  });

  it('listens to child-iframe hashchange without ever mutating window.location', () => {
    const onFrameHashChange = vi.fn();
    let currentSubPath = '/orders/42';
    const originalParentDescriptor = Object.getOwnPropertyDescriptor(window, 'parent');
    window.location.hash = '#/initial-guest';
    Object.defineProperty(window, 'parent', { configurable: true, value: {} });
    const sync = bindChildFrameHashSync({
      getSubPath: () => currentSubPath,
      onFrameHashChange: (next) => {
        currentSubPath = next;
        onFrameHashChange(next);
      },
    });
    try {
      // Never calls window.location.replace on custom-scheme sandboxed iframes
      expect(window.location.hash).toBe('#/initial-guest');
      expect(onFrameHashChange).not.toHaveBeenCalled();

      window.location.hash = '#/orders/99';
      window.dispatchEvent(new HashChangeEvent('hashchange'));
      expect(onFrameHashChange).toHaveBeenCalledTimes(1);
      expect(onFrameHashChange).toHaveBeenCalledWith('/orders/99');

      // Duplicate hashchange matching current subPath is ignored cleanly
      window.dispatchEvent(new HashChangeEvent('hashchange'));
      expect(onFrameHashChange).toHaveBeenCalledTimes(1);
    } finally {
      sync.dispose();
      if (originalParentDescriptor) {
        Object.defineProperty(window, 'parent', originalParentDescriptor);
      } else {
        Object.defineProperty(window, 'parent', { configurable: true, value: window });
      }
    }
  });

  it('hydrates target L2 iframe directly from reused HostState ui_modules in bootStatus before uiModulesList resolves', async () => {
    await i18n.changeLanguage('en');
    const providerMod: SyncedUiModule = {
      id: 'ghcr.io/example/demo-provider',
      storage_key: 'demo-provider--abc123',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: '/models',
            title: 'Models',
            placement: 'sidebar',
            order: 20,
          },
        ],
      },
      ui_sha256: 'sha-provider',
      assets_base_url: 'http://127.0.0.1:17433/mods/ticket-test/demo-mod',
    };
    const pendingList = deferred<SyncedUiModule[]>();
    const bridge = makePersistedBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 3, ui_module_count: 1 },
        ui_modules: [providerMod],
        modules: [],
      }),
      uiModulesList: vi.fn().mockReturnValue(pendingList.promise),
    });

    window.location.hash = '#/m/ghcr.io%2Fexample%2Fdemo-provider/models';
    render(<App bridge={bridge} />);

    const iframe = (await screen.findByTestId(
      'l2-sandbox-iframe-demo-provider--abc123',
    )) as HTMLIFrameElement;
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    const sdk = await connectGuestIframe(iframe);
    expect(sdk.navigation.getSubPath()).toBe('/models');
    pendingList.resolve([providerMod]);
  });

  it('holds Tier-2 URL across initial connecting boot_status and empty pre-sync ui_modules until async peer module sync completes', async () => {
    await i18n.changeLanguage('en');
    const providerMod: SyncedUiModule = {
      id: 'ghcr.io/example/demo-provider',
      storage_key: 'demo-provider--abc123',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: '/models',
            title: 'Models',
            placement: 'sidebar',
            order: 20,
          },
        ],
      },
      ui_sha256: 'sha-provider',
      assets_base_url: 'http://127.0.0.1:17433/mods/ticket-test/demo-mod',
    };

    let emit: ((frame: HostEventFrame) => void) | null = null;
    let currentUiModules: SyncedUiModule[] = [];
    const uiModulesList = vi.fn().mockImplementation(async () => currentUiModules);
    const bridge = makePersistedBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'connecting' },
      }),
      uiModulesList,
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    window.location.hash = '#/m/ghcr.io%2Fexample%2Fdemo-provider/models';
    render(<App bridge={bridge} />);

    // Wait for bootStatus + subscribeHostEvents + initial uiModulesList to settle.
    await waitFor(() => {
      expect(uiModulesList).toHaveBeenCalled();
      expect(emit).not.toBeNull();
    });

    // Real ride-tauri immediately pushes initial watch snapshots before peer sync finishes.
    act(() => {
      emit?.({ type: 'module_sync', data: { phase: 'connecting' } });
      emit?.({ type: 'connection_state', data: { phase: 'connecting' } });
      emit?.({ type: 'ui_modules', data: [] });
    });

    // Still on Tier-2 URL via 404 while sync is in progress; must NOT bounce back to #/daemon.
    expect(window.location.hash).toBe('#/m/ghcr.io%2Fexample%2Fdemo-provider/models');
    expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();

    act(() => {
      emit?.({ type: 'module_sync', data: { phase: 'fetching_manifest' } });
      emit?.({ type: 'connection_state', data: { phase: 'syncing' } });
      emit?.({
        type: 'module_sync',
        data: { phase: 'mounting', completed: 1, total: 3, current: 'provider' },
      });
    });

    expect(window.location.hash).toBe('#/m/ghcr.io%2Fexample%2Fdemo-provider/models');
    expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();

    // Now sync finishes: module_sync: ready arrives slightly ahead of ui_modules.
    currentUiModules = [providerMod];
    act(() => {
      emit?.({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 3, ui_module_count: 1 },
      });
    });
    act(() => {
      emit?.({ type: 'ui_modules', data: [providerMod] });
      emit?.({
        type: 'connection_state',
        data: { phase: 'connected', module_count: 3, ui_module_count: 1 },
      });
    });

    const iframe = (await screen.findByTestId(
      'l2-sandbox-iframe-demo-provider--abc123',
    )) as HTMLIFrameElement;
    await waitFor(() => {
      expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    });
    const sdk = await connectGuestIframe(iframe);
    expect(sdk.navigation.getSubPath()).toBe('/models');
    expect(window.location.hash).toBe('#/m/ghcr.io%2Fexample%2Fdemo-provider/models');
  });

  it('stays on 404 for undefined routes and returns home only when the user clicks Back to home', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makePersistedBridge();

    window.location.hash = '#/unknown/deep/path?foo=1';
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    });
    expect(screen.getByTestId('not-found-path')).toHaveTextContent('/unknown/deep/path?foo=1');
    expect(window.location.hash).toBe('#/unknown/deep/path?foo=1');
    expect(screen.queryByTestId('daemon-list-view')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('not-found-home-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/daemon');
  });
});
