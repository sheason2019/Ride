import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';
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
    centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    centralSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    centralForget: vi.fn().mockResolvedValue([]),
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

describe('HashRouter persistence across boot hydration and sync', () => {
  it('restores deep workspace routes across reload without flashing the Central screen during async boot hydration', async () => {
    await i18n.changeLanguage('en');
    const providerMod: SyncedUiModule = {
      id: 'ghcr.io/example/demo-provider',
      storage_key: 'demo-provider--abc123',
      version: '0.1.0',
      ui_sha256: 'sha-provider',
      origin_url: 'http://demo-mod.localhost:17433',
      host_role: 'peer',
    };

    const bootDef = deferred<BootStatus>();
    const uiDef = deferred<SyncedUiModule[]>();
    const bridge = makePersistedBridge({
      bootStatus: vi.fn().mockReturnValue(bootDef.promise),
      uiModulesList: vi.fn().mockReturnValue(uiDef.promise),
    });

    window.location.hash = '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai';
    render(<App bridge={bridge} />);

    // Before routes finish mounting, a neutral resolving placeholder renders at the exact target URL instead of flashing 404 or bouncing to /central.
    expect(screen.getByTestId('workspace-resolving-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();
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

    // Still waiting on uiModulesList: stay on resolving placeholder at the preserved URL.
    expect(screen.getByTestId('workspace-resolving-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();
    expect(window.location.hash).toBe(
      '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai',
    );

    await act(async () => {
      uiDef.resolve([providerMod]);
    });

    // Once mounted, the resolving placeholder transitions in-place into the live module iframe.
    const iframe = (await screen.findByTestId(
      'module-frame-iframe-demo-provider--abc123',
    )) as HTMLIFrameElement;
    await waitFor(() => {
      expect(screen.queryByTestId('workspace-resolving-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    });
    const { sdk } = attachModuleFrameGuest(iframe);
    expect(sdk.navigation.getState?.()?.activeAppPath).toBe(
      '/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai',
    );
    expect(window.location.hash).toBe(
      '#/m/ghcr.io%2Fexample%2Fdemo-provider/models?filter=openai',
    );
    sdk.dispose?.();
  });

  it('restores Tier-1 central detail and module detail routes on reload and unwinds via back clicks', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const modules: ModuleView[] = [
      {
        id: 'local/demo-module',
        storage_key: 'local_demo-module',
        version: '0.1.0',
        enabled: true,
        explicit: true,
        required_permissions: [],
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

    window.location.hash = '#/central/modules/local%2Fdemo-module';
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('module-detail-view')).toHaveTextContent('local/demo-module');

    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/central/detail');

    await user.click(screen.getByTestId('central-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/central');
  });

  it('hydrates target module iframe directly from reused HostState ui_modules in bootStatus before uiModulesList resolves', async () => {
    await i18n.changeLanguage('en');
    const providerMod: SyncedUiModule = {
      id: 'ghcr.io/example/demo-provider',
      storage_key: 'demo-provider--abc123',
      version: '0.1.0',
      ui_sha256: 'sha-provider',
      origin_url: 'http://demo-mod.localhost:17433',
      host_role: 'peer',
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
      'module-frame-iframe-demo-provider--abc123',
    )) as HTMLIFrameElement;
    await waitFor(() => {
      expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    });
    const { sdk } = attachModuleFrameGuest(iframe);
    expect(sdk.navigation.getState?.()?.activeAppPath).toBe(
      '/m/ghcr.io%2Fexample%2Fdemo-provider/models',
    );
    sdk.dispose?.();
    pendingList.resolve([providerMod]);
  });

  it('holds Tier-2 URL across initial connecting boot_status and empty pre-sync ui_modules until async peer module sync completes', async () => {
    await i18n.changeLanguage('en');
    const providerMod: SyncedUiModule = {
      id: 'ghcr.io/example/demo-provider',
      storage_key: 'demo-provider--abc123',
      version: '0.1.0',
      ui_sha256: 'sha-provider',
      origin_url: 'http://demo-mod.localhost:17433',
      host_role: 'peer',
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

    // Still on Tier-2 URL via resolving placeholder while sync is in progress; must NOT flash 404 or bounce back to #/central.
    expect(window.location.hash).toBe('#/m/ghcr.io%2Fexample%2Fdemo-provider/models');
    expect(screen.getByTestId('workspace-resolving-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();

    act(() => {
      emit?.({ type: 'module_sync', data: { phase: 'fetching_manifest' } });
      emit?.({ type: 'connection_state', data: { phase: 'syncing' } });
      emit?.({
        type: 'module_sync',
        data: { phase: 'mounting', completed: 1, total: 3, current: 'provider' },
      });
    });

    expect(window.location.hash).toBe('#/m/ghcr.io%2Fexample%2Fdemo-provider/models');
    expect(screen.getByTestId('workspace-resolving-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();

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
      'module-frame-iframe-demo-provider--abc123',
    )) as HTMLIFrameElement;
    await waitFor(() => {
      expect(screen.queryByTestId('workspace-resolving-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    });
    const { sdk } = attachModuleFrameGuest(iframe);
    expect(sdk.navigation.getState?.()?.activeAppPath).toBe(
      '/m/ghcr.io%2Fexample%2Fdemo-provider/models',
    );
    expect(window.location.hash).toBe('#/m/ghcr.io%2Fexample%2Fdemo-provider/models');
    sdk.dispose?.();
  });

  it('transitions from resolving placeholder to 404 once boot and uiModules settle and target module does not exist', async () => {
    await i18n.changeLanguage('en');
    const bridge = makePersistedBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      uiModulesList: vi.fn().mockResolvedValue([]),
      moduleWebTarget: vi.fn().mockResolvedValue(null),
    });

    window.location.hash = '#/m/nonexistent-mod/details';
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('workspace-resolving-screen')).not.toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/m/nonexistent-mod/details');
  });

  it('restores Central candidate source and module routes via URL and unwinds cleanly to /central/candidates', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makePersistedBridge({
      candidateList: vi.fn().mockResolvedValue({
        sources: [
          {
            reference: 'ghcr.io/example/catalog:latest',
            enabled: true,
            builtin: false,
            last_synced: '2026-12-30T00:00:00Z',
            module_count: 1,
          },
        ],
        modules: [
          {
            id: 'local/candidate-demo',
            name: 'Candidate Demo',
            summary: 'Demo candidate module',
            source_ref: 'ghcr.io/example/catalog:latest',
            latest_version: '0.2.0',
            status: 'not_installed',
            compatible: true,
            install_spec: 'ghcr.io/example/candidate-demo:0.2.0',
          },
        ],
      }),
    });

    window.location.hash = '#/central/candidates/sources/ghcr.io%2Fexample%2Fcatalog%3Alatest';
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('candidate-source-detail-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('candidate-source-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('candidates-view')).toBeInTheDocument();
      expect(window.location.hash).toBe('#/central/candidates');
    });

    await act(async () => {
      window.location.hash = '#/central/candidates/modules/local%2Fcandidate-demo';
    });
    await waitFor(() => {
      expect(screen.getByTestId('candidate-module-detail-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('candidate-module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('candidates-view')).toBeInTheDocument();
      expect(window.location.hash).toBe('#/central/candidates');
    });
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
    expect(screen.queryByTestId('central-list-view')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('not-found-home-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toBe('#/central');
  });

  it('exits workspace-resolving-screen cleanly when uiModulesList fails and bootStatus omits ui_modules', async () => {
    await i18n.changeLanguage('en');
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {});
    try {
      const bridge = makePersistedBridge({
        bootStatus: vi.fn().mockResolvedValue({
          ready: true,
          connection_ready: true,
          ui_module_count: 0,
          url: 'http://127.0.0.1:17433',
          module_sync: { phase: 'ready' },
        }),
        uiModulesList: vi.fn().mockRejectedValue(new Error('rpc failed')),
        moduleWebTarget: vi.fn().mockResolvedValue(null),
      });

      window.location.hash = '#/m/missing-mod';
      render(<App bridge={bridge} />);

      await waitFor(() => {
        expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
        expect(screen.queryByTestId('workspace-resolving-screen')).not.toBeInTheDocument();
      });
      expect(screen.getByTestId('not-found-path')).toHaveTextContent('/m/missing-mod');
    } finally {
      warnSpy.mockRestore();
    }
  });
});
