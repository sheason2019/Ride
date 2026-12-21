import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
  createSandboxClientSdk,
  type NavigationStateSnapshot,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
  type SharedStateMap,
} from '@ride/sdk';
import { attachSandboxChannel } from '../microfrontends/sandboxChannel';

function makeTheme(): RideThemeSnapshot {
  return { mode: 'light', nativeVibrancy: false };
}

function makeContext(): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: { id: 'local/notes' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
  };
}

function makeNavState(activeNavKey = 'mod:local/notes:/'): NavigationStateSnapshot {
  return {
    routes: [
      {
        key: 'mod:local/notes:/',
        appPath: '/m/local%2Fnotes',
        moduleId: 'local/notes',
        path: '/',
        title: 'Notes',
        placement: 'sidebar',
        isDefault: true,
      },
    ],
    activeAppPath: '/m/local%2Fnotes',
    activeNavKey,
    daemonLabel: 'This device',
    daemonReady: true,
    connectionReady: true,
    pendingBundleCount: 0,
  };
}

function makeFakeIframe() {
  let transferredPort: MessagePort | null = null;
  const iframe = {
    contentWindow: {
      postMessage: vi.fn((data: unknown, _targetOrigin: string, transfer?: Transferable[]) => {
        transferredPort = (transfer?.[0] as MessagePort) ?? null;
        window.dispatchEvent(
          new MessageEvent('message', {
            data,
            ports: transferredPort ? [transferredPort] : [],
          }),
        );
      }),
    },
  } as unknown as HTMLIFrameElement;
  return iframe;
}

describe('navigation state & shared state sandbox channel', () => {
  it('syncs init snapshot + pushed updates for nav-state and shared state and routes RPC calls', async () => {
    const requests: SandboxRpcRequest[] = [];
    const iframe = makeFakeIframe();
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: ['navigation', 'state:write'],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      navigationState: makeNavState(),
      sharedState: { theme: 'light', locale: 'en' },
      onRequest: vi.fn(async (req: SandboxRpcRequest) => {
        requests.push(req);
        if (req.kind === 'navigation:getState') return makeNavState();
        if (req.kind === 'state:patch') {
          const p = req.payload as { entries: SharedStateMap };
          return { theme: 'light', locale: 'en', ...p.entries };
        }
        return {};
      }),
    });
    const clientSdk = await sdkPromise;

    const seenNav: NavigationStateSnapshot[] = [];
    const unsubNav = clientSdk.navigation.subscribeState?.((s) => seenNav.push(s)) ?? (() => {});
    expect(seenNav).toEqual([makeNavState()]);

    const updatedNav = makeNavState('mod:local/updated:/');
    channel.pushNavigationState(updatedNav);
    await waitFor(() => {
      expect(seenNav.at(-1)).toEqual(updatedNav);
    });
    unsubNav();

    const seenState: Array<{ state: SharedStateMap; changed: string[] }> = [];
    const unsubState =
      clientSdk.state?.subscribe((s, changed) => seenState.push({ state: s, changed })) ??
      (() => {});
    expect(seenState.at(0)?.state).toEqual({ theme: 'light', locale: 'en' });

    channel.pushSharedState({ theme: 'dark', locale: 'zh' }, ['theme', 'locale']);
    await waitFor(() => {
      expect(seenState.at(-1)).toEqual({
        state: { theme: 'dark', locale: 'zh' },
        changed: ['theme', 'locale'],
      });
    });
    unsubState();

    await clientSdk.state?.set('theme', 'dark');
    await clientSdk.state?.patch({ locale: 'zh' });
    expect(requests.map((r) => r.kind)).toEqual(['state:patch', 'state:patch']);
    channel.dispose();
  });

  it('allows open shared state reads/subscribe while gating writes by capability', async () => {
    const onRequest = vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' });
    const iframe = makeFakeIframe();
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: ['state:theme'],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      sharedState: { theme: 'light', locale: 'en' },
      onRequest,
    });
    const clientSdk = await sdkPromise;

    await expect(clientSdk.navigation.getState?.()).rejects.toThrow(
      'capability denied (navigation) for module local/notes',
    );
    expect(() => clientSdk.navigation.subscribeState?.(() => {})).toThrow(
      'capability denied (navigation) for module local/notes',
    );

    const seen: SharedStateMap[] = [];
    const unsub = clientSdk.state?.subscribe((s) => seen.push(s)) ?? (() => {});
    expect(seen).toEqual([{ theme: 'light', locale: 'en' }]);
    unsub();

    await clientSdk.state?.set('theme', 'dark');
    await expect(clientSdk.state?.set('locale', 'zh')).rejects.toThrow(
      'capability denied (state:locale) for module local/notes',
    );
    expect(onRequest).toHaveBeenCalledTimes(1);
    channel.dispose();
  });
});
