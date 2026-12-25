import { describe, expect, it, vi } from 'vitest';
import { act, renderHook, waitFor } from '@testing-library/react';
import { HashRouter } from 'react-router';
import '../i18n';
import type { HostEventFrame, ModuleView, SyncedUiModule } from '../state/hostTypes';
import type { HostBridge } from '../state/hostBridge';
import { useHostShell } from '../state/useHostShell';

const sampleModule: SyncedUiModule = {
  id: 'local/demo-mod',
  storage_key: 'local_demo-mod',
  version: '0.1.0',
  origin_url: 'http://local-demo-mod.localhost:41000',
  host_role: 'peer',
};

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    centralsLoad: vi.fn().mockResolvedValue({
      centrals: [{ url: 'https://remote.example', token: 'tok', last_used: '2026-12-09T00:00:00Z' }],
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
    centralSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'https://remote.example',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    centralForget: vi.fn().mockResolvedValue([]),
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

describe('useHostShell Tier-1 Central-first boot and explicit entry selection', () => {
  it('stays on Tier-1 Central page after cold boot Ready/Connected with 0 entries and ignores openEntry until that entry is available', async () => {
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
    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');
    expect(result.current.uiModules).toEqual([]);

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

    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');

    act(() => {
      result.current.openEntry(sampleModule.id);
    });

    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');

    act(() => {
      emit?.({
        type: 'ui_modules',
        data: [sampleModule],
      });
    });

    expect(result.current.uiModules).toEqual([sampleModule]);

    act(() => {
      result.current.openEntry(sampleModule.id);
    });

    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod');
  });

  it('opens any Peer or Central entry explicitly and keeps the workspace URL intact when entries vanish or return', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const centralModule: SyncedUiModule = {
      id: 'local/central-dash',
      storage_key: 'local_central-dash',
      version: '0.1.0',
      origin_url: 'http://local-central-dash.localhost:17433',
      host_role: 'central',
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
      emit?.({ type: 'ui_modules', data: [sampleModule, centralModule] });
    });

    act(() => {
      result.current.openEntry(centralModule.id);
    });
    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fcentral-dash');

    act(() => {
      emit?.({ type: 'ui_modules', data: [] });
    });

    // Unmounted entries stay at their exact URL rather than redirecting back to Tier-1.
    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fcentral-dash');
    expect(result.current.uiModules).toEqual([]);

    // Entries returning keep the current workspace URL intact.
    act(() => {
      emit?.({ type: 'ui_modules', data: [sampleModule, centralModule] });
    });
    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fcentral-dash');

    // Explicit return to Tier-1 stays on Tier-1 even when entries change or return.
    act(() => {
      result.current.openCentralPage();
    });
    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');
  });

  it('stays on Tier-1 Central page after cold boot Ready/Connected with installed entries and keeps Tier-1 stable across background reconnect', async () => {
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

    expect(result.current.centralPageOpen).toBe(true);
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
    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');

    // Explicit openEntry moves to Tier-2
    act(() => {
      result.current.openEntry(sampleModule.id);
    });
    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod');

    // Explicit return to Tier-1 stays on Tier-1 even when connection/sync events replay
    act(() => {
      result.current.openCentralPage();
    });
    expect(result.current.centralPageOpen).toBe(true);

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
    expect(result.current.centralPageOpen).toBe(true);

    // Disconnecting from Tier-2 keeps the current URL (rendered as 404 in App) rather
    // than force-pushing back to Tier-1; explicitly returning to Tier-1 stays there across reconnects.
    act(() => {
      result.current.openEntry(sampleModule.id);
    });
    expect(result.current.centralPageOpen).toBe(false);

    act(() => {
      emit?.({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    expect(result.current.connectionReady).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod');

    act(() => {
      result.current.openCentralPage();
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
    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');
  });

  it('guards openEntry when connectionReady is false and keeps Tier-1 open across centralSwitch until user picks an entry', async () => {
    let emit: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      centralSwitch: vi.fn().mockResolvedValue({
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
      result.current.openEntry(sampleModule.id);
    });
    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod');

    await act(async () => {
      const err = await result.current.switchCentral('https://remote.example', null);
      expect(err).toBeNull();
    });

    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');
    expect(result.current.connectionReady).toBe(false);

    // openEntry is a no-op until connectionReady becomes true
    act(() => {
      result.current.openEntry(sampleModule.id);
    });
    expect(result.current.centralPageOpen).toBe(true);
    expect(window.location.hash).toBe('#/central');

    act(() => {
      emit?.({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    });
    expect(result.current.connectionReady).toBe(true);
    expect(result.current.centralPageOpen).toBe(true);

    act(() => {
      result.current.openEntry(sampleModule.id);
    });
    expect(result.current.centralPageOpen).toBe(false);
    expect(window.location.hash).toBe('#/m/local%2Fdemo-mod');
  });

  it('queries zero-arg bootStatus on mount without subscribing when unready, then invokes bootRetry only on explicit retryBoot', async () => {
    const bootStatus = vi.fn().mockResolvedValue({
      ready: false,
      connection_ready: false,
      ui_module_count: 0,
      url: '',
      module_sync: { phase: 'error', message: 'central offline' },
      error: { code: 'transport', message: 'central offline' },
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
      centralsLoad: vi.fn().mockResolvedValue({
        centrals: [],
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
    expect(result.current.error).toEqual({ code: 'transport', message: 'central offline' });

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

  it('keeps theme and locale at the authoritative snapshot when statePatch rejects', async () => {
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
      statePatch: vi.fn().mockRejectedValue(new Error('forbidden key')),
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });
    expect(result.current.theme).toBe('light');
    expect(result.current.locale).toBe('en');

    await act(async () => {
      await expect(result.current.setTheme('dark')).rejects.toThrow('forbidden key');
      await expect(result.current.setLocale('zh')).rejects.toThrow('forbidden key');
    });

    expect(result.current.theme).toBe('light');
    expect(result.current.locale).toBe('en');
  });

  it('updates installed modules and UI entries live from incoming structured host event frames without manual refresh', async () => {
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const modulesList = vi.fn().mockResolvedValue([]);
    const uiModulesList = vi.fn().mockResolvedValue([]);
    const bridge = makeBridge({
      modulesList,
      uiModulesList,
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emitFrame = cb;
      }),
    });

    const { result } = renderHook(() => useHostShell(bridge), { wrapper: HashRouter });

    await waitFor(() => {
      expect(result.current.booting).toBe(false);
    });
    expect(result.current.modules).toEqual([]);
    expect(result.current.uiModules).toEqual([]);
    expect(modulesList).toHaveBeenCalledTimes(1);
    expect(uiModulesList).toHaveBeenCalledTimes(1);

    const installedModules: ModuleView[] = [
      {
        id: 'ghcr.io/sheason2019/ride-std',
        storage_key: 'ride-std--abc123',
        version: '0.1.2-dev.4',
        enabled: true,
        explicit: true,
        is_meta: true,
        essential: false,
        order: 10,
        source: { kind: 'binary' },
        installed_at: '2026-12-24T00:00:00Z',
        last_error: null,
        required_permissions: [],
        pending_permissions: [],
        dependencies: [],
      },
    ];

    act(() => {
      emitFrame?.({ type: 'modules', data: installedModules });
      emitFrame?.({ type: 'ui_modules', data: [sampleModule] });
    });

    expect(result.current.modules).toEqual(installedModules);
    expect(result.current.uiModules).toEqual([sampleModule]);
    expect(modulesList).toHaveBeenCalledTimes(1);
    expect(uiModulesList).toHaveBeenCalledTimes(1);
  });
});
