import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
  attachSandboxChannel,
  createHostModuleSdk,
  createSandboxClientSdk,
  type NavigationStateSnapshot,
  type PreferencesSnapshot,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
} from '@ride/sdk';

function makeTheme(): RideThemeSnapshot {
  return { mode: 'light', nativeVibrancy: false, tokens: {} };
}

function makeContext(): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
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

describe('navigation state & preferences host SDK', () => {
  it('exposes navigation state, subscribeState, openCommandPalette, and preferences when capability-gated', async () => {
    const navListeners = new Set<(s: NavigationStateSnapshot) => void>();
    const prefListeners = new Set<(p: PreferencesSnapshot) => void>();
    const openCommandPalette = vi.fn();
    const setThemePreference = vi.fn().mockResolvedValue(undefined);
    const setLocalePreference = vi.fn().mockResolvedValue(undefined);

    const sdk = createHostModuleSdk({
      moduleId: 'local/notes',
      capabilities: ['navigation', 'preferences'],
      getNavigationState: () => makeNavState(),
      subscribeNavigationState: (cb) => {
        navListeners.add(cb);
        return () => navListeners.delete(cb);
      },
      openCommandPalette,
      getPreferences: () => makePrefs('light'),
      subscribePreferences: (cb) => {
        prefListeners.add(cb);
        return () => prefListeners.delete(cb);
      },
      setThemePreference,
      setLocalePreference,
      getContext: async () => makeContext(),
      subscribeContext: () => () => {},
      getThemeSnapshot: makeTheme,
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: () => {},
      platform: 'android',
      locale: 'en',
    });

    expect((sdk.layout as Record<string, unknown>).topBar).toBeUndefined();
    expect(await sdk.navigation.getState?.()).toEqual(makeNavState());

    const seenNav: NavigationStateSnapshot[] = [];
    const unsubNav = sdk.navigation.subscribeState?.((s) => seenNav.push(s)) ?? (() => {});
    expect(seenNav).toHaveLength(1);
    navListeners.forEach((cb) => cb(makeNavState('mod:local/other:/')));
    expect(seenNav.at(-1)?.activeNavKey).toBe('mod:local/other:/');
    unsubNav();

    await sdk.navigation.openCommandPalette?.();
    expect(openCommandPalette).toHaveBeenCalledTimes(1);

    expect(await sdk.preferences?.get()).toEqual(makePrefs('light'));
    await sdk.preferences?.setTheme('dark');
    await sdk.preferences?.setLocale('zh');
    expect(setThemePreference).toHaveBeenCalledWith('dark');
    expect(setLocalePreference).toHaveBeenCalledWith('zh');

    const seenPrefs: PreferencesSnapshot[] = [];
    const unsubPrefs = sdk.preferences?.subscribe((p) => seenPrefs.push(p)) ?? (() => {});
    prefListeners.forEach((cb) => cb(makePrefs('dark')));
    expect(seenPrefs.at(-1)?.theme).toBe('dark');
    unsubPrefs();
  });

  it('denies navigation.getState / openCommandPalette / preferences without declared capabilities', async () => {
    const sdk = createHostModuleSdk({
      moduleId: 'local/notes',
      capabilities: [],
      getContext: async () => makeContext(),
      subscribeContext: () => () => {},
      getThemeSnapshot: makeTheme,
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: () => {},
      platform: 'android',
      locale: 'en',
    });

    await expect(sdk.navigation.getState?.()).rejects.toThrow(
      'capability denied (navigation) for module local/notes',
    );
    await expect(sdk.navigation.openCommandPalette?.()).rejects.toThrow(
      'capability denied (navigation) for module local/notes',
    );
    await expect(sdk.preferences?.get()).rejects.toThrow(
      'capability denied (preferences) for module local/notes',
    );
    await expect(sdk.preferences?.setTheme('dark')).rejects.toThrow(
      'capability denied (preferences) for module local/notes',
    );
  });
});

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
      locale: 'en',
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

    await clientSdk.navigation.openCommandPalette?.();
    await clientSdk.preferences?.setTheme('dark');
    await clientSdk.preferences?.setLocale('zh');
    expect(requests.map((r) => r.kind)).toEqual([
      'navigation:openCommandPalette',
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
      locale: 'en',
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
