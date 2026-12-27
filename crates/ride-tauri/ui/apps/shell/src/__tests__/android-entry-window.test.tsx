import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor, act } from '@testing-library/react';
import { App } from '../App';
import { openAndroidEntryWindow } from '../state/androidEntryBridge';
import type { HostBridge } from '../state/hostBridge';
import type { HostEventFrame, ModuleView, PendingApprovalRequest, SyncedUiModule } from '../state/hostTypes';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';

const CHAT_UI_MODULE: SyncedUiModule = {
  id: 'ride-std-chat',
  storage_key: 'ride-std-chat',
  version: '0.1.2-dev.5',
  origin_url: 'http://ride-std-chat.localhost:41234',
  host_role: 'peer',
  title: 'Ride Standard AI Suite',
  title_i18n: { zh: 'Ride 标准 AI 套件', en: 'Ride Standard AI Suite' },
};

const CHAT_MODULE_VIEW: ModuleView = {
  id: 'ride-std-chat',
  storage_key: 'ride-std-chat',
  version: '0.1.2-dev.5',
  enabled: true,
  essential: true,
  order: 0,
  source: { kind: 'binary' },
  installed_at: '2026-12-27T00:00:00Z',
  last_error: null,
};

function makeBridge(overrides: Partial<HostBridge> = {}) {
  let onFrame: ((frame: HostEventFrame) => void) | null = null;
  const bridge: HostBridge = {
    stateLoad: async () => ({ theme: 'light', locale: 'zh' }),
    statePatch: async (patch) => ({ theme: 'light', locale: 'zh', ...patch }),
    centralsLoad: async () => ({
      centrals: [{ url: 'http://192.0.2.54:17433', token: 'tok', last_used: '2026-12-27' }],
      current: 'http://192.0.2.54:17433',
      token: 'tok',
    }),
    bootStatus: async () => ({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://192.0.2.54:17433',
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      ui_modules: [CHAT_UI_MODULE],
      modules: [CHAT_MODULE_VIEW],
    }),
    centralSwitch: async (url) => ({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url,
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    centralForget: async () => [],
    moduleInstallUrl: async (id) => ({ id, version: '0.1.2-dev.5', enabled: true }),
    moduleInstallBytes: async () => ({ id: '', version: '0.1.2-dev.5', enabled: true }),
    moduleSetEnabled: async (id, enabled) => ({ id, version: '0.1.2-dev.5', enabled }),
    modulesList: async () => [CHAT_MODULE_VIEW],
    uiModulesList: async () => [CHAT_UI_MODULE],
    moduleWebTarget: async (id) => (id === 'ride-std-chat' ? CHAT_UI_MODULE : null),
    permissionsPending: async () => [],
    permissionResolve: vi.fn(async () => true),
    syncModules: async () => ({ phase: 'ready', module_count: 1, ui_module_count: 1 }),
    subscribeHostEvents: async (listener) => {
      onFrame = listener;
    },
    pickModuleArchive: async () => null,
    ...overrides,
  };
  return {
    bridge,
    emit: (frame: HostEventFrame) => onFrame?.(frame),
  };
}

describe('Android dedicated entry windows (Scheme B)', () => {
  beforeEach(() => {
    window.location.hash = '';
    delete (window as { RideAndroidMain?: unknown }).RideAndroidMain;
    delete (window as { RideAndroidEntryHost?: unknown }).RideAndroidEntryHost;
    delete (window as { __rideHandleBack?: unknown }).__rideHandleBack;
  });

  afterEach(() => {
    delete (window as { RideAndroidMain?: unknown }).RideAndroidMain;
    delete (window as { RideAndroidEntryHost?: unknown }).RideAndroidEntryHost;
    delete (window as { __rideHandleBack?: unknown }).__rideHandleBack;
  });

  it('opens an entry in a dedicated window from MainActivity and keeps MainActivity on CentralScreen', async () => {
    const openEntryWindow = vi.fn(async () => true);
    const { bridge } = makeBridge({ openEntryWindow });
    window.location.hash = '#/central/detail';

    render(<App bridge={bridge} />);
    const enterBtn = await screen.findByTestId('central-enter-server-btn');
    fireEvent.click(enterBtn);

    const entryRow = await screen.findByTestId('central-entry-ride-std-chat');
    fireEvent.click(entryRow);

    await waitFor(() => {
      expect(openEntryWindow).toHaveBeenCalledWith({
        centralKey: 'http://192.0.2.54:17433',
        moduleId: 'ride-std-chat',
        subPath: '/',
        title: 'Ride 标准 AI 套件',
      });
    });
    expect(window.location.hash).toBe('#/central/detail');
  });

  it('boots directly into entry-window-booting, syncs task title, renders PermissionApprovalDialog, and handles root back & removal', async () => {
    const updateTaskTitle = vi.fn();
    const focusMainActivity = vi.fn();
    const moveToBack = vi.fn();
    const closeEntryTask = vi.fn();

    (window as unknown as { RideAndroidEntryHost: unknown }).RideAndroidEntryHost = {
      entryContextJson: () =>
        JSON.stringify({
          slotIndex: 0,
          centralKey: 'http://192.0.2.54:17433',
          moduleId: 'ride-std-chat',
          initialSubPath: '/',
          title: 'Ride 标准 AI 套件',
        }),
      updateTaskTitle,
      focusMainActivity,
      moveToBack,
      closeEntryTask,
    };

    let resolveBoot!: (status: Awaited<ReturnType<HostBridge['bootStatus']>>) => void;
    const permissionResolve = vi.fn(async () => true);
    const moduleWebTarget = vi.fn(async (id: string) =>
      id === 'ride-std-chat' ? CHAT_UI_MODULE : null,
    );
    const { bridge, emit } = makeBridge({
      bootStatus: () =>
        new Promise((resolve) => {
          resolveBoot = resolve;
        }),
      permissionResolve,
      moduleWebTarget,
    });

    render(<App bridge={bridge} />);
    expect(await screen.findByTestId('entry-window-booting')).toBeTruthy();

    await act(async () => {
      resolveBoot({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://192.0.2.54:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        ui_modules: [CHAT_UI_MODULE],
        modules: [CHAT_MODULE_VIEW],
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeTruthy();
      expect(updateTaskTitle).toHaveBeenCalledWith('Ride 标准 AI 套件');
    });

    // At root of dedicated entry window, back handler returns false so native moves task to back.
    const handleBack = (window as unknown as { __rideHandleBack?: () => boolean }).__rideHandleBack;
    expect(handleBack?.()).toBe(false);

    // Runtime permission approval dialog renders inside the dedicated entry window.
    const req: PendingApprovalRequest = {
      request_id: 'req-1',
      caller: 'ride-std-chat',
      provider: 'ride-std-provider',
      permission: 'provider:invoke',
      description: 'Invoke model provider',
      created_at_ms: Date.now(),
      expires_at_ms: Date.now() + 60_000,
    };
    await act(async () => {
      emit({ type: 'pending_permissions', data: [req] });
    });
    expect(await screen.findByTestId('runtime-permission-dialog')).toBeTruthy();
    fireEvent.click(screen.getByTestId('runtime-perm-allow-once'));
    await waitFor(() => {
      expect(permissionResolve).toHaveBeenCalledWith('req-1', 'allow_once');
    });

    // Removing the module closes the dedicated entry task.
    moduleWebTarget.mockResolvedValueOnce(null);
    await act(async () => {
      emit({
        type: 'modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_modules: ['ride-std-chat'],
          ui_modules: [],
        },
      });
    });
    await waitFor(() => {
      expect(closeEntryTask).toHaveBeenCalled();
    });
  });

  it('keeps RPC callbacks intact across re-renders when booting without an explicit bridge prop', async () => {
    const win = window as unknown as {
      RideAndroidEntryHost: {
        entryContextJson: () => string;
        invoke: (reqId: number, method: string, argsJson: string) => void;
        subscribeHostEvents: () => void;
        updateTaskTitle: (title: string) => void;
      };
      __rideOnEntryRpcResult?: (reqId: number, ok: boolean, payloadJson: string) => void;
      __rideOnEntryHostEvent?: (frameJson: string) => void;
    };

    const responses: Record<string, unknown> = {
      state_load: { theme: 'light', locale: 'zh' },
      centrals_load: {
        centrals: [{ url: 'http://192.0.2.54:17433', token: 'tok', last_used: '2026-12-27' }],
        current: 'http://192.0.2.54:17433',
        token: 'tok',
      },
      boot_status: {
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://192.0.2.54:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        ui_modules: [CHAT_UI_MODULE],
        modules: [CHAT_MODULE_VIEW],
      },
      modules_list: [CHAT_MODULE_VIEW],
      ui_modules_list: [CHAT_UI_MODULE],
      permissions_pending: [],
    };

    const updateTaskTitle = vi.fn();
    win.RideAndroidEntryHost = {
      entryContextJson: () =>
        JSON.stringify({
          slotIndex: 0,
          centralKey: 'http://192.0.2.54:17433',
          moduleId: 'ride-std-chat',
          initialSubPath: '/',
          title: 'Ride 标准 AI 套件',
        }),
      invoke: (reqId, method) => {
        const delay = method === 'state_load' ? 0 : 15;
        setTimeout(() => {
          win.__rideOnEntryRpcResult?.(reqId, true, JSON.stringify(responses[method] ?? null));
        }, delay);
      },
      subscribeHostEvents: () => {
        setTimeout(() => {
          win.__rideOnEntryHostEvent?.(JSON.stringify({ type: 'ui_modules', data: [CHAT_UI_MODULE] }));
        }, 5);
      },
      updateTaskTitle,
    };

    render(<App />);
    expect(await screen.findByTestId('entry-window-booting')).toBeTruthy();

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeTruthy();
      expect(updateTaskTitle).toHaveBeenCalledWith('Ride 标准 AI 套件');
    });
    const iframe = document.querySelector('iframe');
    expect(iframe?.getAttribute('src')).toContain(CHAT_UI_MODULE.origin_url);
  });

  it('delegates openAndroidEntryWindow directly to window.RideAndroidMain and consumes initial hash route', async () => {
    const nativeOpen = vi.fn(() => true);
    const consumeInitialHashRoute = vi.fn(() => '#/central/detail');
    (window as unknown as { RideAndroidMain: unknown }).RideAndroidMain = {
      openEntryWindow: nativeOpen,
      consumeInitialHashRoute,
    };

    expect(
      openAndroidEntryWindow({
        centralKey: 'http://192.0.2.54:17433',
        moduleId: 'ride-std-chat',
        subPath: '/s/1',
        title: 'Ride 标准 AI 套件',
      }),
    ).toBe(true);
    expect(nativeOpen).toHaveBeenCalledWith(
      'http://192.0.2.54:17433',
      'ride-std-chat',
      '/s/1',
      'Ride 标准 AI 套件',
    );

    const { bridge } = makeBridge();
    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(consumeInitialHashRoute).toHaveBeenCalled();
      expect(window.location.hash).toBe('#/central/detail');
    });
  });

  it('renders localized fallback inside GlassSectionEmpty on boot error and stops looping on boot_failed stream_end', async () => {
    const subscribeHostEvents = vi.fn(async (listener: (frame: HostEventFrame) => void) => {
      listener({
        type: 'error',
        error: { code: 'transport', message: '' },
      });
      listener({
        type: 'stream_end',
        reason: 'boot_failed',
      });
    });
    const retryBoot = vi.fn(async () => ({
      ready: false,
      connection_ready: false,
      ui_module_count: 0,
      url: '',
      module_sync: { phase: 'error' as const, message: '' },
      error: { code: 'transport', message: '' },
    }));

    (window as unknown as { RideAndroidEntryHost: unknown }).RideAndroidEntryHost = {
      entryContextJson: () =>
        JSON.stringify({
          slotIndex: 0,
          centralKey: 'http://192.0.2.54:17433',
          moduleId: 'ride-std-chat',
          initialSubPath: '/',
          title: 'Ride 标准 AI 套件',
        }),
    };

    const { bridge } = makeBridge({
      bootStatus: async () => ({
        ready: false,
        connection_ready: false,
        ui_module_count: 0,
        url: '',
        module_sync: { phase: 'error', message: '' },
        error: { code: 'transport', message: '' },
      }),
      bootRetry: retryBoot,
      subscribeHostEvents,
    });

    render(<App bridge={bridge} />);
    const errorBox = await screen.findByTestId('entry-window-error');
    expect(errorBox.textContent).not.toContain('centralOffline');
    expect(errorBox.querySelector('[data-slot="glass-section-empty"]')).toBeTruthy();

    fireEvent.click(errorBox.querySelector('button')!);
    await waitFor(() => {
      expect(retryBoot).toHaveBeenCalledTimes(1);
    });
    expect(subscribeHostEvents).not.toHaveBeenCalled();

    // Also verify boot_failed stream_end after a ready boot does not re-subscribe.
    const { bridge: bridge2 } = makeBridge({ subscribeHostEvents });
    const second = render(<App bridge={bridge2} />);
    await waitFor(() => {
      expect(subscribeHostEvents).toHaveBeenCalledTimes(1);
    });
    second.unmount();
  });

  it('dispatches cross-module MiniApp opens from Chat into a dedicated Activity and hosts non-entry MiniApps cleanly', async () => {
    const NOVEL_ID = 'ghcr.io/sheason2019/ride-std-ext-novel';
    const novelWebTarget: SyncedUiModule = {
      id: NOVEL_ID,
      storage_key: 'ride-std-ext-novel',
      version: '0.1.2-dev.5',
      origin_url: 'http://ride-std-ext-novel.localhost:41234',
      host_role: 'peer',
    };

    // Part A: Chat's dedicated Android entry window dispatches MiniApp open via openEntryWindow.
    const openEntryWindow = vi.fn(async () => true);
    (window as unknown as { RideAndroidEntryHost: unknown }).RideAndroidEntryHost = {
      entryContextJson: () =>
        JSON.stringify({
          slotIndex: 0,
          centralKey: 'http://192.0.2.54:17433',
          moduleId: 'ride-std-chat',
          initialSubPath: '/',
          title: 'Ride 标准 AI 套件',
        }),
    };
    const chatHost = makeBridge({
      openEntryWindow,
      moduleWebTarget: async (id) => {
        if (id === 'ride-std-chat') return CHAT_UI_MODULE;
        if (id === NOVEL_ID) return novelWebTarget;
        return null;
      },
    });
    const chatView = render(<App bridge={chatHost.bridge} />);
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-chat',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);

    await act(async () => {
      await chatSdk.navigation.navigateApp(
        `/m/${encodeURIComponent(NOVEL_ID)}`,
        { push: true, title: '动态小说' },
      );
    });
    expect(openEntryWindow).toHaveBeenCalledWith({
      centralKey: 'http://192.0.2.54:17433',
      moduleId: NOVEL_ID,
      subPath: '/',
      title: '动态小说',
    });
    expect(screen.queryByTestId('module-frame-iframe-ride-std-ext-novel')).not.toBeInTheDocument();
    chatSdk.dispose?.();
    chatView.unmount();

    // Part B: Dedicated Android entry window booted for a non-entry MiniApp resolves via moduleWebTarget.
    window.location.hash = '';
    const updateTaskTitle = vi.fn();
    const moveToBack = vi.fn();
    const closeEntryTask = vi.fn();
    let resolveNovelTarget!: (value: SyncedUiModule | null) => void;
    (window as unknown as { RideAndroidEntryHost: unknown }).RideAndroidEntryHost = {
      entryContextJson: () =>
        JSON.stringify({
          slotIndex: 1,
          centralKey: 'http://192.0.2.54:17433',
          moduleId: NOVEL_ID,
          initialSubPath: '/',
          title: '动态小说',
        }),
      updateTaskTitle,
      moveToBack,
      closeEntryTask,
    };
    const novelHost = makeBridge({
      uiModulesList: async () => [CHAT_UI_MODULE],
      moduleWebTarget: async (id) => {
        if (id === NOVEL_ID) {
          return new Promise((resolve) => {
            resolveNovelTarget = resolve;
          });
        }
        return null;
      },
    });
    render(<App bridge={novelHost.bridge} />);

    // While moduleWebTarget is resolving, keep showing booting screen instead of flashing 404.
    expect(await screen.findByTestId('entry-window-booting')).toBeInTheDocument();
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    await waitFor(() => {
      expect(typeof resolveNovelTarget).toBe('function');
    });

    await act(async () => {
      resolveNovelTarget(novelWebTarget);
    });

    const novelIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-ext-novel',
    )) as HTMLIFrameElement;
    expect(novelIframe.getAttribute('src')).toContain(novelWebTarget.origin_url);
    expect(updateTaskTitle).toHaveBeenCalledWith('动态小说');
    expect(closeEntryTask).not.toHaveBeenCalled();

    const { sdk: novelSdk } = attachModuleFrameGuest(novelIframe);
    await act(async () => {
      await novelSdk.navigation.goBack();
    });
    expect(moveToBack).toHaveBeenCalledTimes(1);
    novelSdk.dispose?.();
  });
});
