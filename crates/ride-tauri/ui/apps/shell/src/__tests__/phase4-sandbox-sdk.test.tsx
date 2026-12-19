import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import {
  createSandboxClientSdk,
  type RideModuleContext,
  type RideModuleSdk,
} from '@ride/sdk';
import type { HostEventFrame, PrefsSnapshot, SyncedUiModule } from '../state/hostTypes';
import { ToastProvider } from '@ride/ui';
import { App } from '../App';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import type { HostBridge } from '../state/hostBridge';
import { createBrowserFallbackBridge } from './fixtures/browserFallbackBridge';

function makeContext(id: string): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: { id },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: true,
  };
}

function connectMockIframe(iframe: HTMLIFrameElement): Promise<RideModuleSdk> {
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

function connectRawPortIframe(iframe: HTMLIFrameElement): Promise<MessagePort> {
  return new Promise((resolve) => {
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: {
        postMessage: (_data: unknown, _origin: string, transfer?: Transferable[]) => {
          resolve(transfer![0] as MessagePort);
        },
      },
    });
    fireEvent.load(iframe);
  });
}

function makeShellBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  const fallback = createBrowserFallbackBridge();
  const prefs: PrefsSnapshot = {
    theme: 'light',
    locale: 'en',
    daemons: [],
    current: '',
    token: '',
  };
  return {
    ...fallback,
    prefsLoad: vi.fn().mockResolvedValue(prefs),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 2, ui_module_count: 2 },
    }),
    ...overrides,
  };
}

describe('Phase 4 Uniform L2 Sandbox Runtime & Scoped @ride/sdk', () => {
  it('enforces uniform L2 iframe mounting with sandbox permissions', () => {
    const mod: SyncedUiModule = {
      id: 'ghcr.io/sheason2019/ride-std-chat',
      storage_key: 'ride-std-chat',
      version: '0.1.0',
      ui: {
        assets: 'ui/chat',
        entry: 'ui/chat/index.html',
        routes: [{ path: '/', title: 'Chat', placement: 'sidebar', is_default: true }],
        capabilities: ['context.read'],
      },
    };

    render(
      <L2SandboxHost
        mod={mod}
        context={makeContext('ghcr.io/sheason2019/ride-std-chat')}
        themeSnapshot={{ mode: 'light', nativeVibrancy: true }}
        isCompact={false}
      />,
    );

    const iframe = screen.getByTestId('l2-sandbox-iframe-ride-std-chat') as HTMLIFrameElement;
    expect(iframe.tagName).toBe('IFRAME');
    expect(iframe.getAttribute('sandbox')).toBe(
      'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox',
    );
    expect(iframe.getAttribute('allow')).toBe('clipboard-write');
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin');
    expect(iframe.getAttribute('src')).toBe('ride-mod://ride-std-chat/index.html');
    expect(iframe.style.backgroundColor).toBe('transparent');
  });

  it('binds host caller identity on sdk.ext.http & sdk.rpc.call and rejects spoofing or unauthorized targets', async () => {
    const moduleExtHttp = vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { ok: true } });
    const moduleRpc = vi.fn().mockResolvedValue({ echoed: true });

    const mod: SyncedUiModule = {
      id: 'acme/notes',
      storage_key: 'notes',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        routes: [{ path: '/', title: 'Notes', placement: 'sidebar' }],
        capabilities: [
          'ext_http:self',
          'rpc:self',
          'ext_http:interface:ghcr.io/sheason2019/ride-api/dispatch',
        ],
      },
    };

    render(
      <L2SandboxHost
        mod={mod}
        host={{ moduleExtHttp, moduleRpc }}
        context={makeContext('acme/notes')}
        themeSnapshot={{ mode: 'light' }}
        isCompact={false}
      />,
    );
    const guest = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-notes') as HTMLIFrameElement,
    );

    // Even if an attacker injects caller in payload, host binds 'acme/notes'
    await (guest.ext.http as (opts: unknown) => Promise<unknown>)({
      caller: 'acme/admin',
      target: 'self',
      method: 'GET',
      path: '/items',
    });
    expect(moduleExtHttp).toHaveBeenCalledWith(
      'acme/notes',
      'acme/notes',
      'GET',
      '/items',
      {},
      undefined,
    );

    await guest.rpc.call({ target: 'self', channel: 'sync', request: { op: 'ping' } });
    expect(moduleRpc).toHaveBeenCalledWith('acme/notes', 'acme/notes', { op: 'ping' }, 'sync');

    // Authorized interface-targeted ext_http works with bound caller
    await guest.ext.http({
      target: 'interface:ghcr.io/sheason2019/ride-api/dispatch',
      method: 'GET',
      path: '/machines',
    });
    expect(moduleExtHttp).toHaveBeenLastCalledWith(
      'acme/notes',
      'interface:ghcr.io/sheason2019/ride-api/dispatch',
      'GET',
      '/machines',
      {},
      undefined,
    );

    // context:get bootstraps the guest without a context.read declaration
    // (neither hostSdk nor mod declares it, like ride-std-chat/workspace).
    await expect(guest.context.get()).resolves.toMatchObject({
      moduleIdentity: { id: 'acme/notes' },
    });

    // Unauthorized cross-module rpc and ext_http rejected
    await expect(
      guest.rpc.call({ target: 'acme/vault', request: { op: 'steal' } }),
    ).rejects.toThrow(/capability denied \(rpc:acme\/vault\)/);
    await expect(
      guest.ext.http({ target: 'other/secret', method: 'GET', path: '/' }),
    ).rejects.toThrow(/capability denied \(ext_http:other\/secret\)/);

    // Tauri Failure objects ({ code, message }) reject with `.message` instead of "[object Object]"
    moduleExtHttp.mockRejectedValueOnce({ code: 'internal', message: 'provider route failed' });
    await expect(
      guest.ext.http({ target: 'self', method: 'GET', path: '/meta' }),
    ).rejects.toThrow('provider route failed');
  });

  it('preserves live iframes across route switches, forwards navigateModule params, and evicts on disable/upgrade/daemon-switch', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const makeMod = (module: string, version: string, order: number, isDefault = false): SyncedUiModule => ({
      id: `local/${module}`,
      storage_key: module,
      version,
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        routes: [
          {
            path: '/home',
            title: module,
            placement: 'sidebar',
            order,
            is_default: isDefault,
          },
        ],
        capabilities: ['context.read', 'navigation'],
      },
      ui_sha256: `sha-${module}-${version}`,
    });

    const initialMods = [makeMod('mod-alpha', '0.1.0', 10, true), makeMod('mod-beta', '0.1.0', 20)];
    let currentUrl = 'http://127.0.0.1:17433';

    const bridge = makeShellBridge({
      uiModulesList: vi.fn().mockResolvedValue(initialMods),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
      daemonSwitch: vi.fn().mockImplementation(async (nextUrl: string) => {
        currentUrl = nextUrl;
        return {
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: currentUrl,
          bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        };
      }),
    });

    render(
      <ToastProvider>
        <App bridge={bridge} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    const alphaFrame = (await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-mod-alpha'),
    )) as HTMLIFrameElement;
    const alphaPort = await connectRawPortIframe(alphaFrame);

    // Helper for RPC calls on alphaPort
    let nextId = 1;
    const callAlpha = (kind: string, payload: unknown) =>
      new Promise<unknown>((resolve, reject) => {
        const id = nextId++;
        const onMsg = (ev: MessageEvent) => {
          if (ev.data?.id !== id) return;
          alphaPort.removeEventListener('message', onMsg);
          if (ev.data.ok) resolve(ev.data.result);
          else reject(new Error(ev.data.error));
        };
        alphaPort.addEventListener('message', onMsg);
        alphaPort.start?.();
        alphaPort.postMessage({ id, kind, payload });
      });

    // Navigate from mod-alpha to /settings/bundles -> opens Tier-1 Daemon Detail
    // while keeping mod-alpha's iframe warm if returning or routing to Daemon page.
    await act(async () => {
      await callAlpha('navigation:navigateApp', { targetRoute: '/settings/bundles' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-mod-alpha')).toBe(alphaFrame);
    });

    // navigateModule delivers routeParams to target module
    await act(async () => {
      await callAlpha('navigation:navigateModule', {
        target: 'local/mod-beta',
        path: '/detail',
        params: { docId: 'd-77' },
      });
    });
    const betaFrame = (await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-mod-beta'),
    )) as HTMLIFrameElement;
    const betaGuest = await connectMockIframe(betaFrame);
    const betaCtx = await betaGuest.context.get();
    expect(betaCtx.routePath).toBe('/detail');
    expect(betaCtx.routeParams).toEqual({ docId: 'd-77' });

    // Switching back to mod-alpha preserves the exact same iframe DOM instance
    await act(async () => {
      await betaGuest.navigation.navigateModule('local/mod-alpha', '/home');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-alpha')).toBe(alphaFrame);

    // Upgrading mod-beta evicts old mod-beta slot; disabling mod-alpha evicts mod-alpha slot
    // and shows 404 until navigating to the upgraded mod-beta route
    act(() => {
      eventCb!({ type: 'ui_modules', data: [makeMod('mod-beta', '0.2.0', 20, true)] });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-alpha')).not.toBeInTheDocument();
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    });
    act(() => {
      window.location.hash = '#/m/local%2Fmod-beta/mod-beta';
      window.dispatchEvent(new PopStateEvent('popstate'));
    });
    const upgradedBetaFrame = (await screen.findByTestId(
      'l2-sandbox-iframe-mod-beta',
    )) as HTMLIFrameElement;
    expect(upgradedBetaFrame).not.toBe(betaFrame);

    // Disconnecting drops the active workspace slots
    act(() => {
      eventCb!({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-beta')).not.toBeInTheDocument();
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    });
  });
});
