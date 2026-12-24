import { describe, expect, it, vi } from 'vitest';
import { act, renderHook, waitFor } from '@testing-library/react';
import { HashRouter } from 'react-router';
import '../i18n';
import type { HostEventFrame, SyncedUiModule } from '../state/hostTypes';
import type { HostBridge } from '../state/hostBridge';
import { useHostShell } from '../state/useHostShell';

const sampleModule: SyncedUiModule = {
  id: 'local/demo-mod',
  storage_key: 'local_demo-mod',
  version: '0.1.0',
  ui: {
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
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    daemonsLoad: vi.fn().mockResolvedValue({
      daemons: [{ url: 'https://remote.example', token: 'tok', last_used: '2026-12-09T00:00:00Z' }],
      current: '',
      token: '',
    }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'https://remote.example',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: {} }),
    moduleInstallBytes: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: {} }),
    moduleSetEnabled: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: {} }),
    modulesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncModules: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

describe('useHostShell Tier-1 Daemon-first boot and explicit workspace entry', () => {
  it('stays on Tier-1 Daemon page after cold boot Ready/Connected with 0 modules and blocks enterWorkspace until a module route is available', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });

    expect(result.current.ready).toBe(true);
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');
    expect(result.current.activeNav).toBeNull();
    expect(result.current.hasAvailableRoutes).toBe(false);
    expect(result.current.canEnterWorkspace).toBe(false);

    act(() => {
      emit?.({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 0,
          ui_module_count: 0,
        },
      });
      emit?.({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      });
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');

    act(() => {
      result.current.enterWorkspace();
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');
    expect(result.current.activeNav).toBeNull();

    act(() => {
      emit?.({
        type: 'ui_modules',
        data: [sampleModule],
      });
    });

    expect(result.current.hasAvailableRoutes).toBe(true);
    expect(result.current.canEnterWorkspace).toBe(true);
    expect(result.current.activeNav).toBe('mod:local/demo-mod:/home');

    act(() => {
      result.current.enterWorkspace();
    });

    expect(result.current.daemonPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');
  });

  it('counts settings_tab routes as enterable and returns to the daemon detail start when all routes disappear inside Tier-2', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const settingsOnlyModule: SyncedUiModule = {
      id: 'local/settings-mod',
      storage_key: 'local_settings-mod',
      version: '0.1.0',
      ui: {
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

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

    await waitFor(() => {
      expect(result.current.connectionReady).toBe(true);
    });

    act(() => {
      emit?.({ type: 'ui_modules', data: [settingsOnlyModule] });
    });

    expect(result.current.hasAvailableRoutes).toBe(true);
    expect(result.current.canEnterWorkspace).toBe(true);
    expect(result.current.activeNav).toBe('mod:local/settings-mod:/prefs');

    act(() => {
      emit?.({ type: 'ui_modules', data: [sampleModule, settingsOnlyModule] });
    });
    expect(result.current.hasAvailableRoutes).toBe(true);

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');

    act(() => {
      emit?.({ type: 'ui_modules', data: [] });
    });

    // Unmounted routes stay at their exact URL rather than redirecting back to Tier-1.
    expect(result.current.daemonPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');
    expect(result.current.activeNav).toBeNull();
    expect(result.current.hasAvailableRoutes).toBe(false);

    // Routes returning keep the current workspace URL intact and restore activeNav.
    act(() => {
      emit?.({ type: 'ui_modules', data: [sampleModule, settingsOnlyModule] });
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(result.current.activeNav).toBe('mod:local/demo-mod:/home');

    // Explicit return to Tier-1 stays on Tier-1 even when routes change or return.
    act(() => {
      result.current.openDaemonPage();
    });
    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');

    // Selecting a settings_tab route keeps its URL when all routes vanish, and
    // returning manually to Tier-1 later elects the default route cleanly once routes return.
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    act(() => {
      result.current.setActiveNav('mod:local/settings-mod:/prefs');
    });
    act(() => {
      emit?.({ type: 'ui_modules', data: [] });
    });
    expect(window.location.hash).toBe('#/m/local%2Fsettings-mod/prefs');
    expect(result.current.hasAvailableRoutes).toBe(false);
  });

  it('stays on Tier-1 Daemon page after cold boot Ready/Connected with installed modules and keeps Tier-1 stable across background reconnect', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue([sampleModule]),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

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
          ui_module_count: 1,
        },
      });
      emit?.({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
      emit?.({
        type: 'ui_modules',
        data: [sampleModule],
      });
    });

    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');
    expect(result.current.activeNav).toBe('mod:local/demo-mod:/home');

    // Explicit enter moves to Tier-2
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');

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
          ui_module_count: 1,
        },
      });
      emit?.({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    });
    expect(result.current.daemonPageOpen).toBe(true);

    // Disconnecting from Tier-2 keeps the current URL (rendered as 404 in App) rather
    // than force-pushing back to Tier-1; explicitly returning to Tier-1 stays there across reconnects.
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);

    act(() => {
      emit?.({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    expect(result.current.connectionReady).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');

    act(() => {
      result.current.openDaemonPage();
      emit?.({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 1,
          ui_module_count: 1,
        },
      });
    });
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');
  });

  it('guards enterWorkspace when connectionReady is false and keeps Tier-1 open across daemonSwitch until user enters', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      daemonSwitch: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'https://remote.example',
        module_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue([sampleModule]),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emit = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });
    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');

    await act(async () => {
      const err = await result.current.switchDaemon('https://remote.example', null);
      expect(err).toBeNull();
    });

    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');
    expect(result.current.connectionReady).toBe(false);

    // enterWorkspace is a no-op until connectionReady becomes true
    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/daemon');

    act(() => {
      emit?.({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    });
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.daemonPageOpen).toBe(true);

    act(() => {
      result.current.enterWorkspace();
    });
    expect(result.current.daemonPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod/home');
  });

  it('queries zero-arg bootStatus on mount without subscribing when unready, then invokes bootRetry only on explicit retryBoot', async () => {
    const bootStatus = vi.fn().mockResolvedValue({
      ready: false,
      connection_ready: false,
      ui_module_count: 0,
      url: '',
      module_sync: { phase: 'error', message: 'daemon offline' },
      error: { code: 'transport', message: 'daemon offline' },
    });
    const bootRetry = vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      ui_modules: [sampleModule],
    });
    const subscribeHostEvents = vi.fn().mockResolvedValue(undefined);
    const bridge = makeBridge({
      daemonsLoad: vi.fn().mockResolvedValue({
        daemons: [],
        current: 'https://remote.example',
        token: 'secret-tok',
      }),
      bootStatus,
      bootRetry,
      uiModulesList: vi.fn().mockResolvedValue([sampleModule]),
      subscribeHostEvents,
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });

    expect(bootStatus).toHaveBeenCalledTimes(1);
    expect(bootStatus).toHaveBeenCalledWith();
    expect(bootRetry).not.toHaveBeenCalled();
    expect(subscribeHostEvents).not.toHaveBeenCalled();
    expect(result.current.ready).toBe(false);
    expect(result.current.error).toEqual({ code: 'transport', message: 'daemon offline' });

    await act(async () => {
      await result.current.retryBoot();
    });

    expect(bootRetry).toHaveBeenCalledTimes(1);
    expect(bootRetry).toHaveBeenCalledWith();
    expect(subscribeHostEvents).toHaveBeenCalledTimes(1);
    expect(result.current.ready).toBe(true);
    expect(result.current.error).toBeNull();
    expect(result.current.uiModules).toEqual([sampleModule]);
  });

  it('keeps sharedState, theme, and locale at the authoritative snapshot when statePatch rejects', async () => {
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en', custom: 'ok' }),
      statePatch: vi.fn().mockRejectedValue(new Error('forbidden key')),
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });
    expect(result.current.sharedState).toEqual({ theme: 'light', locale: 'en', custom: 'ok' });
    expect(result.current.theme).toBe('light');
    expect(result.current.locale).toBe('en');

    await act(async () => {
      await expect(
        result.current.patchSharedState({ theme: 'dark', locale: 'zh', custom: 'mutated' }),
      ).rejects.toThrow('forbidden key');
    });

    expect(result.current.sharedState).toEqual({ theme: 'light', locale: 'en', custom: 'ok' });
    expect(result.current.theme).toBe('light');
    expect(result.current.locale).toBe('en');
  });
});
