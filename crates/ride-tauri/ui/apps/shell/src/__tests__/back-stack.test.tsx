import { useState } from 'react';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import '../i18n';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';
import type { HostEventFrame, SyncedUiModule } from '../state/hostTypes';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import {
  handleRideBack,
  installRideBackHandler,
  registerBackHandler,
  useBackHandler,
} from '../state/backStack';

function rideBack(): boolean {
  const win = window as unknown as { __rideHandleBack?: () => boolean };
  expect(typeof win.__rideHandleBack).toBe('function');
  return win.__rideHandleBack!();
}

function resolved<T>(value: T) {
  return vi.fn().mockResolvedValue(value);
}

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: resolved({ theme: 'light', locale: 'en' }),
    statePatch: resolved({ theme: 'light', locale: 'en' }),
    centralsLoad: resolved({ centrals: [], current: '', token: '' }),
    bootStatus: resolved({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    centralSwitch: resolved(null),
    centralForget: resolved([]),
    moduleInstallUrl: resolved({
      name: 'x',
      version: '0.1.0',
      enabled: true,
      pending: {},
    }),
    moduleInstallBytes: resolved({
      name: 'x',
      version: '0.1.0',
      enabled: true,
      pending: {},
    }),
    moduleSetEnabled: resolved({
      name: 'x',
      version: '0.1.0',
      enabled: true,
      pending: {},
    }),
    modulesList: resolved([]),
    uiModulesList: resolved([]),
    syncModules: resolved({
      phase: 'ready',
      module_count: 1,
      ui_module_count: 1,
    }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickModuleArchive: resolved(null),
    ...overrides,
  } as HostBridge;
}

function makeEntryMod(module: string): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: `local_${module}`,
    version: '0.1.0',
    ui_sha256: `sha-${module}`,
    origin_url: `http://local-${module}.localhost:17433`,
    host_role: 'peer',
  };
}

afterEach(() => {
  const win = window as unknown as { __rideHandleBack?: () => boolean };
  delete win.__rideHandleBack;
  sessionStorage.clear();
});

describe('ride back stack (pure)', () => {
  it('consumes LIFO and stops at the first handler returning true', () => {
    const calls: string[] = [];
    const offBottom = registerBackHandler(() => {
      calls.push('bottom');
      return true;
    });
    const offMiddle = registerBackHandler(() => {
      calls.push('middle');
      return false;
    });
    const offTop = registerBackHandler(() => {
      calls.push('top');
      return true;
    });
    try {
      expect(handleRideBack()).toBe(true);
      expect(calls).toEqual(['top']);
    } finally {
      offTop();
      offMiddle();
      offBottom();
    }
    expect(handleRideBack()).toBe(false);
  });

  it('falls through false handlers and a consuming busy handler blocks layers below', () => {
    const calls: string[] = [];
    const offs = [
      registerBackHandler(() => {
        calls.push('page');
        return true;
      }),
      registerBackHandler(() => {
        calls.push('busy-dialog');
        return true;
      }),
      registerBackHandler(() => {
        calls.push('sheet');
        return false;
      }),
    ];
    try {
      expect(handleRideBack()).toBe(true);
      expect(calls).toEqual(['sheet', 'busy-dialog']);
    } finally {
      offs.forEach((off) => off());
    }
  });

  it('exposes window.__rideHandleBack while installed and removes it on uninstall', () => {
    const uninstall = installRideBackHandler();
    try {
      expect(rideBack()).toBe(false);
    } finally {
      uninstall();
    }
    const win = window as unknown as { __rideHandleBack?: unknown };
    expect(win.__rideHandleBack).toBeUndefined();
  });
});

function Layer({
  label,
  active,
  onConsume,
}: {
  label: string;
  active: boolean;
  onConsume: (label: string) => void;
}) {
  useBackHandler(
    () => {
      onConsume(label);
      return true;
    },
    active,
  );
  return null;
}

describe('useBackHandler activation order', () => {
  it('stacks by activation time, not mount time', async () => {
    const user = userEvent.setup();
    const calls: string[] = [];
    function Harness() {
      const [open, setOpen] = useState<string[]>([]);
      const consume = (label: string) => {
        calls.push(label);
        setOpen((prev) => prev.filter((entry) => entry !== label));
      };
      useBackHandler(() => {
        calls.push('base');
        return true;
      });
      return (
        <>
          <button type="button" data-testid="open-a" onClick={() => setOpen(['a'])}>
            A
          </button>
          <button
            type="button"
            data-testid="open-b"
            onClick={() => setOpen((prev) => [...prev, 'b'])}
          >
            B
          </button>
          <Layer label="a" active={open.includes('a')} onConsume={consume} />
          <Layer label="b" active={open.includes('b')} onConsume={consume} />
        </>
      );
    }

    render(<Harness />);
    const uninstall = installRideBackHandler();
    try {
      await user.click(screen.getByTestId('open-a'));
      await user.click(screen.getByTestId('open-b'));

      act(() => {
        expect(rideBack()).toBe(true);
      });
      expect(calls).toEqual(['b']);

      act(() => {
        expect(rideBack()).toBe(true);
      });
      expect(calls).toEqual(['b', 'a']);

      act(() => {
        expect(rideBack()).toBe(true);
      });
      expect(calls).toEqual(['b', 'a', 'base']);
    } finally {
      uninstall();
    }
  });
});

describe('Android back through the shell', () => {
  it('closes the install dialog, returns from central detail to the list, then reports false at the root', async () => {
    const user = userEvent.setup();
    render(<App bridge={makeBridge()} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    act(() => {
      expect(rideBack()).toBe(false);
    });

    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-install-empty-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-module-install-dialog')).toBeInTheDocument();
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    act(() => {
      expect(rideBack()).toBe(false);
    });
  });

  it('consumes back without closing while an install is busy (non-dismissible)', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      moduleInstallUrl: vi.fn(() => new Promise<never>(() => {})),
    });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-install-empty-btn'));
    const input = await screen.findByTestId('central-module-install-input');
    await user.type(input, 'ghcr.io/sheason2019/ride-std');
    await user.click(screen.getByTestId('module-install-url-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('module-install-url-btn')).toBeDisabled();
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    expect(screen.getByTestId('central-module-install-dialog')).toBeInTheDocument();
    expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
  });

  it('unwinds workspace entry back to central detail, then list, then false at the list root', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      uiModulesList: resolved([makeEntryMod('chat-mod'), makeEntryMod('models-mod')]),
    });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-entries-dialog')).toBeInTheDocument();
    });
    // Back while entries dialog is open closes the dialog without popping central-detail-view
    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.queryByTestId('central-entries-dialog')).not.toBeInTheDocument();
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-local_chat-mod'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
    });

    const chatFrameEl = screen.getByTestId('module-frame-iframe-local_chat-mod') as HTMLIFrameElement;
    const { sdk: guestSdk } = attachModuleFrameGuest(chatFrameEl);
    await act(async () => {
      await guestSdk.navigation.navigateApp('/m/local%2Fmodels-mod');
    });
    guestSdk.dispose?.();
    await waitFor(() => {
      const modelsFrame = screen.getByTestId(
        'module-frame-iframe-local_models-mod',
      ) as HTMLIFrameElement;
      expect(
        modelsFrame.closest('[data-testid^="module-frame-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
    });

    // Back from workspace returns to central detail
    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    // Back from central detail returns to central list
    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    act(() => {
      expect(rideBack()).toBe(false);
    });
  });

  it('pushes a full-screen MiniApp on top of keep-alive Chat and pops back via goBack and Android back without reloading Chat', async () => {
    const user = userEvent.setup();
    const miniTarget: SyncedUiModule = {
      id: 'local/mini-notes',
      storage_key: 'local_mini-notes',
      version: '0.1.0',
      ui_sha256: 'sha-mini',
      origin_url: 'http://local-mini-notes.localhost:41000',
      host_role: 'peer',
    };
    const bridge = makeBridge({
      uiModulesList: resolved([makeEntryMod('chat-mod')]),
      moduleWebTarget: vi.fn(async (id: string) => (id === 'local/mini-notes' ? miniTarget : null)),
    });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-local_chat-mod'));
    await waitFor(() => {
      expect(screen.getByTestId('module-frame-iframe-local_chat-mod')).toBeInTheDocument();
    });

    const chatIframeBefore = screen.getByTestId(
      'module-frame-iframe-local_chat-mod',
    ) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframeBefore);

    // Push non-entry MiniApp with subPath + query onto the native stack
    await act(async () => {
      await chatSdk.navigation.navigateApp(
        '/m/local%2Fmini-notes/board?tab=1',
        { push: true },
      );
    });

    const miniIframe = await waitFor(() => {
      const el = screen.getByTestId('module-frame-iframe-local_mini-notes') as HTMLIFrameElement;
      expect(el.getAttribute('src')).toBe(
        'http://local-mini-notes.localhost:41000/board?tab=1&v=sha-mini',
      );
      expect(
        el.closest('[data-testid^="module-frame-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      return el;
    });
    expect(window.location.hash).toBe('#/m/local%2Fmini-notes/board?tab=1');
    expect(sessionStorage.getItem('ride.workspace.pushedStack')).not.toBeNull();

    // Underlying Chat iframe remains mounted in DOM (keep-alive) and inactive while covered
    expect(screen.getByTestId('module-frame-iframe-local_chat-mod')).toBe(chatIframeBefore);
    expect(
      chatIframeBefore
        .closest('[data-testid^="module-frame-slot-"]')
        ?.getAttribute('data-view-active'),
    ).toBeNull();

    // MiniApp calls sdk.navigation.goBack() -> pops back to the same live Chat iframe
    const { sdk: miniSdk } = attachModuleFrameGuest(miniIframe);
    await act(async () => {
      await miniSdk.navigation.goBack();
    });
    miniSdk.dispose?.();

    await waitFor(() => {
      expect(screen.queryByTestId('module-frame-iframe-local_mini-notes')).not.toBeInTheDocument();
      expect(
        chatIframeBefore
          .closest('[data-testid^="module-frame-slot-"]')
          ?.getAttribute('data-view-active'),
      ).toBe('true');
    });
    expect(screen.getByTestId('module-frame-iframe-local_chat-mod')).toBe(chatIframeBefore);
    expect(window.location.hash).toBe('#/m/local%2Fchat-mod');
    expect(sessionStorage.getItem('ride.workspace.pushedStack')).toBeNull();

    // Push again and unwind via Android back: MiniApp -> Chat (keep-alive) -> Central detail
    const { sdk: chatSdk2 } = attachModuleFrameGuest(chatIframeBefore);
    await act(async () => {
      await chatSdk2.navigation.navigateApp('/m/local%2Fmini-notes/board', { push: true });
    });
    await waitFor(() => {
      expect(screen.getByTestId('module-frame-iframe-local_mini-notes')).toBeInTheDocument();
      expect(window.location.hash).toBe('#/m/local%2Fmini-notes/board');
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.queryByTestId('module-frame-iframe-local_mini-notes')).not.toBeInTheDocument();
      expect(screen.getByTestId('module-frame-iframe-local_chat-mod')).toBe(chatIframeBefore);
      expect(window.location.hash).toBe('#/m/local%2Fchat-mod');
    });
    chatSdk2.dispose?.();
    chatSdk.dispose?.();

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
  });

  it('refreshes stacked MiniApps once per modules_updated seq, preserves frame on IPC error, rejects unsafe subPath, and clears stack on base route switch', async () => {
    const user = userEvent.setup();
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const chatMod = makeEntryMod('chat-mod');
    const otherMod = makeEntryMod('other-mod');
    const miniV1: SyncedUiModule = {
      id: 'local/mini-notes',
      storage_key: 'local_mini-notes',
      version: '0.1.0',
      ui_sha256: 'sha-v1',
      origin_url: 'http://local-mini-notes.localhost:41000',
      host_role: 'peer',
    };
    const miniV2: SyncedUiModule = {
      ...miniV1,
      version: '0.2.0',
      ui_sha256: 'sha-v2',
    };
    let nextTargetResult: Promise<SyncedUiModule | null> | null = null;
    const moduleWebTarget = vi.fn(async (id: string): Promise<SyncedUiModule | null> => {
      if (id !== 'local/mini-notes') return null;
      if (nextTargetResult) {
        const res = nextTargetResult;
        nextTargetResult = null;
        return res;
      }
      return miniV1;
    });
    const bridge = makeBridge({
      uiModulesList: resolved([chatMod, otherMod]),
      moduleWebTarget,
      subscribeHostEvents: vi.fn(async (cb) => {
        emitFrame = cb;
      }),
    });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-local_chat-mod'));
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-local_chat-mod',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);

    // Emit an earlier modules_updated for mini-notes before opening it: pushing must not loop.
    act(() => {
      emitFrame?.({
        type: 'modules_updated',
        data: {
          generation: 1,
          reason: 'hot_reload',
          changed_modules: ['local/mini-notes'],
          ui_modules: [chatMod, otherMod],
        },
      });
    });

    // Unsafe subPath must reject instead of mounting a blank iframe.
    await expect(
      chatSdk.navigation.navigateApp('/m/local%2Fmini-notes///evil.example', { push: true }),
    ).rejects.toThrow(/Invalid module route/);
    expect(screen.queryByTestId('module-frame-iframe-local_mini-notes')).not.toBeInTheDocument();

    // Push valid MiniApp -> moduleWebTarget called once for initial push, zero extra calls from older update.
    moduleWebTarget.mockClear();
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/local%2Fmini-notes/board', { push: true });
    });
    await waitFor(() => {
      expect(screen.getByTestId('module-frame-iframe-local_mini-notes')).toHaveAttribute(
        'src',
        'http://local-mini-notes.localhost:41000/board?v=sha-v1',
      );
    });
    expect(moduleWebTarget).toHaveBeenCalledTimes(1);

    // Hot-reload update for mini-notes calls moduleWebTarget exactly once (no infinite loop).
    moduleWebTarget.mockClear();
    nextTargetResult = Promise.resolve(miniV2);
    act(() => {
      emitFrame?.({
        type: 'modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_modules: ['local/mini-notes'],
          ui_modules: [chatMod, otherMod],
        },
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('module-frame-iframe-local_mini-notes')).toHaveAttribute(
        'src',
        'http://local-mini-notes.localhost:41000/board?v=sha-v2',
      );
    });
    expect(moduleWebTarget).toHaveBeenCalledTimes(1);

    // Transient IPC rejection during modules_updated preserves the open MiniApp frame.
    const errSpy = vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      moduleWebTarget.mockClear();
      nextTargetResult = Promise.reject(new Error('transient ipc failure'));
      act(() => {
        emitFrame?.({
          type: 'modules_updated',
          data: {
            generation: 3,
            reason: 'hot_reload',
            changed_modules: ['local/mini-notes'],
            ui_modules: [chatMod, otherMod],
          },
        });
      });
      await waitFor(() => {
        expect(moduleWebTarget).toHaveBeenCalledTimes(1);
      });
      expect(screen.getByTestId('module-frame-iframe-local_mini-notes')).toHaveAttribute(
        'src',
        'http://local-mini-notes.localhost:41000/board?v=sha-v2',
      );
    } finally {
      errSpy.mockRestore();
    }

    // Switching base workspace route clears the pushed stack cleanly.
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/local%2Fother-mod');
    });
    await waitFor(() => {
      expect(screen.getByTestId('module-frame-iframe-local_other-mod')).toBeInTheDocument();
      expect(screen.queryByTestId('module-frame-iframe-local_mini-notes')).not.toBeInTheDocument();
    });
    chatSdk.dispose?.();
  });

  it('keeps pushed MiniApp mounted across transient connection_state dips and delegates Android back to active guest back handlers', async () => {
    const user = userEvent.setup();
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const chatMod = makeEntryMod('chat-mod');
    const miniTarget: SyncedUiModule = {
      id: 'local/mini-novel',
      storage_key: 'local_mini-novel',
      version: '0.1.0',
      ui_sha256: 'sha-novel',
      origin_url: 'http://local-mini-novel.localhost:41000',
      host_role: 'peer',
    };
    const bridge = makeBridge({
      uiModulesList: resolved([chatMod]),
      moduleWebTarget: vi.fn(async (id: string) => (id === 'local/mini-novel' ? miniTarget : null)),
      subscribeHostEvents: vi.fn(async (cb) => {
        emitFrame = cb;
      }),
    });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-local_chat-mod'));
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-local_chat-mod',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);

    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/local%2Fmini-novel', { push: true });
    });
    const miniIframe = (await screen.findByTestId(
      'module-frame-iframe-local_mini-novel',
    )) as HTMLIFrameElement;
    const { sdk: miniSdk } = attachModuleFrameGuest(miniIframe);

    // Transient connection dip must NOT unmount workspace or wipe the pushed MiniApp stack.
    act(() => {
      emitFrame?.({ type: 'connection_state', data: { phase: 'connecting' } });
    });
    expect(screen.getByTestId('module-frame-iframe-local_chat-mod')).toBe(chatIframe);
    expect(screen.getByTestId('module-frame-iframe-local_mini-novel')).toBe(miniIframe);
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();

    act(() => {
      emitFrame?.({
        type: 'connection_state',
        data: { phase: 'connected', module_count: 1, ui_module_count: 1 },
      });
    });
    expect(screen.getByTestId('module-frame-iframe-local_mini-novel')).toBe(miniIframe);

    // Guest registers an internal sub-route back handler (e.g., play -> detail -> library).
    const steps: string[] = ['play', 'detail'];
    let unregister: (() => void) | undefined;
    const registerNext = () => {
      unregister?.();
      unregister = miniSdk.navigation.registerBackHandler?.(() => {
        if (steps.length > 0) {
          steps.pop();
          if (steps.length === 0) unregister?.();
          return true;
        }
        return false;
      });
    };
    act(() => {
      registerNext();
    });

    // Wait for ride:back-state message to reach ModuleFrame.
    await waitFor(() => {
      act(() => {
        expect(rideBack()).toBe(true);
      });
      expect(steps).toEqual(['play']);
    });
    // MiniApp stays mounted while consuming internal back presses.
    expect(screen.getByTestId('module-frame-iframe-local_mini-novel')).toBe(miniIframe);

    act(() => {
      expect(rideBack()).toBe(true);
    });
    expect(steps).toEqual([]);
    expect(screen.getByTestId('module-frame-iframe-local_mini-novel')).toBe(miniIframe);

    // Once unregistered, Android back pops the MiniApp back to Chat.
    await waitFor(() => {
      act(() => {
        expect(rideBack()).toBe(true);
      });
      expect(screen.queryByTestId('module-frame-iframe-local_mini-novel')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('module-frame-iframe-local_chat-mod')).toBe(chatIframe);

    miniSdk.dispose?.();
    chatSdk.dispose?.();
  });
});
