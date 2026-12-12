import { describe, expect, it, vi } from 'vitest';
import { act, renderHook, waitFor } from '@testing-library/react';
import '../i18n';
import type { HostEventFrame, PrefsSnapshot, SyncedUiModule } from '@ride/sdk';
import type { HostBridge } from '../state/hostBridge';
import { useHostShell } from '../state/useHostShell';

const sampleModule: SyncedUiModule = {
  bundle: 'demo-bundle',
  version: '0.1.0',
  module: 'demo-mod',
  ui: {
    trust: 'sandboxed',
    mode: 'iframe',
    assets: 'ui',
    entry: 'ui/index.html',
    capabilities: ['context.read'],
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

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  const prefs: PrefsSnapshot = {
    theme: 'light',
    locale: 'en',
    daemons: [{ url: 'https://remote.example', token: 'tok', last_used: '2026-12-09T00:00:00Z' }],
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
      url: 'https://remote.example',
      bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundlesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

describe('useHostShell Tier-1 Daemon-first boot and explicit workspace entry', () => {
  it('stays on Tier-1 Daemon page after cold boot Ready/Connected with 0 bundles and blocks enterWorkspace until a module route is available', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge));

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });

    expect(result.current.ready).toBe(true);
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);
    expect(result.current.activeNav).toBe('settings');
    expect(result.current.hasAvailableRoutes).toBe(false);
    expect(result.current.canEnterWorkspace).toBe(false);

    act(() => {
      emit?.({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 0,
          client_module_count: 0,
          ui_module_count: 0,
        },
      });
      emit?.({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      });
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);

    act(() => {
      result.current.enterWorkspace();
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);
    expect(result.current.activeNav).toBe('settings');

    act(() => {
      emit?.({
        type: 'ui_modules',
        data: [sampleModule],
      });
    });

    expect(result.current.hasAvailableRoutes).toBe(true);
    expect(result.current.canEnterWorkspace).toBe(true);
    expect(result.current.activeNav).toBe('mod:demo-bundle/demo-mod:/home');

    act(() => {
      result.current.enterWorkspace();
    });

    expect(result.current.daemonPageOpen).toBe(false);
    expect(result.current.hasEnteredWorkspace).toBe(true);
  });

  it('does not count settings-only routes as enterable and returns to the daemon detail start when all sidebar routes disappear inside Tier-2', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const settingsOnlyModule: SyncedUiModule = {
      bundle: 'settings-bundle',
      version: '0.1.0',
      module: 'settings-mod',
      ui: {
        trust: 'sandboxed',
        mode: 'iframe',
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: [],
        routes: [
          {
            path: '/prefs',
            title: 'Prefs',
            placement: 'settings_tab',
            order: 10,
          },
        ],
      },
    };
    const bridge = makeBridge({
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge));

    await waitFor(() => {
      expect(result.current.connectionReady).toBe(true);
    });

    act(() => {
      emit?.({ type: 'ui_modules', data: [settingsOnlyModule] });
    });

    expect(result.current.hasAvailableRoutes).toBe(false);
    expect(result.current.canEnterWorkspace).toBe(false);

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);

    act(() => {
      emit?.({ type: 'ui_modules', data: [sampleModule] });
    });
    expect(result.current.hasAvailableRoutes).toBe(true);

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);

    act(() => {
      emit?.({ type: 'ui_modules', data: [] });
    });

    await waitFor(() => {
      expect(result.current.daemonPageOpen).toBe(true);
    });
    expect(result.current.activeNav).toBe('settings');
    expect(result.current.hasAvailableRoutes).toBe(false);

    // Routes returning must not auto-re-enter Tier-2 (no re-entry loop),
    // and the remembered module route was cleared on the way out.
    act(() => {
      emit?.({ type: 'ui_modules', data: [sampleModule] });
    });
    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.activeNav).toBe('mod:demo-bundle/demo-mod:/home');

    // Leaving Tier-2 from the settings nav itself also returns to Tier-1
    // once no sidebar route remains.
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    act(() => {
      result.current.setActiveNav('settings');
    });
    act(() => {
      emit?.({ type: 'ui_modules', data: [settingsOnlyModule] });
    });
    await waitFor(() => {
      expect(result.current.daemonPageOpen).toBe(true);
    });
    expect(result.current.hasAvailableRoutes).toBe(false);
  });

  it('stays on Tier-1 Daemon page after cold boot Ready/Connected with installed bundles and keeps Tier-1 stable across background reconnect', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      bootStart: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue([sampleModule]),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge));

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.connectionReady).toBe(false);

    act(() => {
      emit?.({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 1,
          client_module_count: 1,
          ui_module_count: 1,
        },
      });
      emit?.({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
      emit?.({
        type: 'ui_modules',
        data: [sampleModule],
      });
    });

    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);
    expect(result.current.activeNav).toBe('mod:demo-bundle/demo-mod:/home');

    // Explicit enter moves to Tier-2
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(result.current.hasEnteredWorkspace).toBe(true);

    // Explicit return to Tier-1 stays on Tier-1 even when connection/sync events replay
    act(() => {
      result.current.openDaemonPage();
    });
    expect(result.current.daemonPageOpen).toBe(true);

    act(() => {
      emit?.({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 1,
          client_module_count: 1,
          ui_module_count: 1,
        },
      });
      emit?.({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    });
    expect(result.current.daemonPageOpen).toBe(true);

    // Disconnecting from Tier-2 returns to Tier-1 and stays there after background reconnect
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);

    act(() => {
      emit?.({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    expect(result.current.connectionReady).toBe(false);
    expect(result.current.daemonPageOpen).toBe(true);

    act(() => {
      emit?.({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 1,
          client_module_count: 1,
          ui_module_count: 1,
        },
      });
    });
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);
  });

  it('guards enterWorkspace when connectionReady is false and keeps Tier-1 open across daemonSwitch until user enters', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      daemonSwitch: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'https://remote.example',
        bundle_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue([sampleModule]),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge));
    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(result.current.hasEnteredWorkspace).toBe(true);

    await act(async () => {
      const err = await result.current.switchDaemon('https://remote.example', null);
      expect(err).toBeNull();
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);
    expect(result.current.connectionReady).toBe(false);

    // enterWorkspace is a no-op until connectionReady becomes true
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(true);
    expect(result.current.hasEnteredWorkspace).toBe(false);

    act(() => {
      emit?.({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    });
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(result.current.hasEnteredWorkspace).toBe(true);
  });
});
