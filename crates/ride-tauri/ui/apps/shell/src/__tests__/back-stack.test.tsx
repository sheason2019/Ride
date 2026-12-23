import { useState } from 'react';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, it, vi } from 'vitest';
import '../i18n';
import { createSandboxClientSdk } from '@ride/sdk';
import type { SyncedUiModule } from '../state/hostTypes';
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
    daemonsLoad: resolved({ daemons: [], current: '', token: '' }),
    bootStatus: resolved({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    daemonSwitch: resolved(null),
    daemonForget: resolved([]),
    bundleInstallUrl: resolved({
      name: 'x',
      version: '0.1.0',
      enabled: true,
      pending: {},
    }),
    bundleInstallBytes: resolved({
      name: 'x',
      version: '0.1.0',
      enabled: true,
      pending: {},
    }),
    bundleSetEnabled: resolved({
      name: 'x',
      version: '0.1.0',
      enabled: true,
      pending: {},
    }),
    bundlesList: resolved([]),
    uiModulesList: resolved([]),
    syncBundles: resolved({
      phase: 'ready',
      module_count: 1,
      ui_module_count: 1,
    }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleArchive: resolved(null),
    ...overrides,
  } as HostBridge;
}

function makeSidebarMod(module: string, isDefault = false): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: `local_${module}`,
    version: '0.1.0',
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      capabilities: ['agent.read', 'navigation'],
      routes: [
        {
          path: `/${module}`,
          title: module,
          placement: 'sidebar',
          icon: null,
          order: 10,
          is_default: isDefault,
        },
      ],
    },
    ui_sha256: `sha-${module}`,
    assets_base_url: `http://127.0.0.1:17433/mods/ticket-test/local_${module}`,
  };
}

afterEach(() => {
  const win = window as unknown as { __rideHandleBack?: () => boolean };
  delete win.__rideHandleBack;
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
  it('closes the install dialog, returns from daemon detail to the list, then reports false at the root', async () => {
    const user = userEvent.setup();
    render(<App bridge={makeBridge()} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    act(() => {
      expect(rideBack()).toBe(false);
    });

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-install-empty-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-bundle-install-dialog')).toBeInTheDocument();
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    act(() => {
      expect(rideBack()).toBe(false);
    });
  });

  it('consumes back without closing while an install is busy (non-dismissible)', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      bundleInstallUrl: vi.fn(() => new Promise<never>(() => {})),
    });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-install-empty-btn'));
    const input = await screen.findByTestId('daemon-bundle-install-input');
    await user.type(input, 'ghcr.io/sheason2019/ride-std');
    await user.click(screen.getByTestId('bundle-install-url-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('bundle-install-url-btn')).toBeDisabled();
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    expect(screen.getByTestId('daemon-bundle-install-dialog')).toBeInTheDocument();
    expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
  });

  it('unwinds non-default workspace route to the default route, then to the daemon page, then false at the list root', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      uiModulesList: resolved([makeSidebarMod('chat-mod', true), makeSidebarMod('models-mod', false)]),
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
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
    });

    const chatFrameEl = screen.getByTestId('l2-sandbox-iframe-local_chat-mod') as HTMLIFrameElement;
    const guestSdkPromise = createSandboxClientSdk();
    Object.defineProperty(chatFrameEl, 'contentWindow', {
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
    fireEvent.load(chatFrameEl);
    const guestSdk = await guestSdkPromise;
    await act(async () => {
      await guestSdk.navigation.navigateApp('/m/local%2Fmodels-mod/models-mod');
    });
    await waitFor(() => {
      const modelsFrame = screen.getByTestId(
        'l2-sandbox-iframe-local_models-mod',
      ) as HTMLIFrameElement;
      expect(
        modelsFrame.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      const chatFrame = screen.getByTestId(
        'l2-sandbox-iframe-local_chat-mod',
      ) as HTMLIFrameElement;
      expect(
        chatFrame.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
    });

    act(() => {
      expect(rideBack()).toBe(true);
    });
    await waitFor(() => {
      expect(
        screen.getByTestId('daemon-screen').closest('[aria-hidden="true"]'),
      ).toBeNull();
    });

    act(() => {
      expect(rideBack()).toBe(false);
    });
  });
});
