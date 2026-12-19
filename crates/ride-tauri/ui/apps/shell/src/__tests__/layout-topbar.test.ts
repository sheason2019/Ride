import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
  createSandboxClientSdk,
  type NavigationStateSnapshot,
  type PreferencesSnapshot,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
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

function makePrefs(theme: PreferencesSnapshot['theme'] = 'light'): PreferencesSnapshot {
  return { theme, locale: 'en' };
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

describe('navigation state & preferences sandbox channel', () => {
  it('syncs init snapshot + pushed updates for nav-state and preferences and routes RPC calls', async () => {
    const requests: SandboxRpcRequest[] = [];
    const iframe = makeFakeIframe();
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: ['navigation', 'preferences'],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      navigationState: makeNavState(),
      preferences: makePrefs('light'),
      onRequest: vi.fn(async (req: SandboxRpcRequest) => {
        requests.push(req);
        return req.kind === 'navigation:getState' ? makeNavState() : null;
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

    const seenPrefs: PreferencesSnapshot[] = [];
    const unsubPrefs = clientSdk.preferences?.subscribe((p) => seenPrefs.push(p)) ?? (() => {});
    expect(seenPrefs).toEqual([makePrefs('light')]);

    channel.pushPreferences({ theme: 'dark', locale: 'zh' });
    await waitFor(() => {
      expect(seenPrefs.at(-1)).toEqual({ theme: 'dark', locale: 'zh' });
    });
    unsubPrefs();

    await clientSdk.preferences?.setTheme('dark');
    await clientSdk.preferences?.setLocale('zh');
    expect(requests.map((r) => r.kind)).toEqual([
      'preferences:setTheme',
      'preferences:setLocale',
    ]);
    channel.dispose();
  });

  it('denies sandbox RPCs without declared navigation / preferences capabilities', async () => {
    const onRequest = vi.fn().mockResolvedValue(null);
    const iframe = makeFakeIframe();
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      onRequest,
    });
    const clientSdk = await sdkPromise;

    await expect(clientSdk.navigation.getState?.()).rejects.toThrow(
      'capability denied (navigation) for module local/notes',
    );
    await expect(clientSdk.preferences?.setTheme('dark')).rejects.toThrow(
      'capability denied (preferences) for module local/notes',
    );
    expect(() => clientSdk.navigation.subscribeState?.(() => {})).toThrow(
      'capability denied (navigation) for module local/notes',
    );
    expect(() => clientSdk.preferences?.subscribe(() => {})).toThrow(
      'capability denied (preferences) for module local/notes',
    );
    expect(onRequest).not.toHaveBeenCalled();
    channel.dispose();
  });
});
