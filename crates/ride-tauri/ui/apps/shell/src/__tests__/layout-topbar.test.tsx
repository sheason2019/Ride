import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import {
  connectHostBridge,
  type NavigationStateSnapshot,
  type RideShellPreferences,
} from '@ride/sdk';
import { ModuleFrame } from '../components/ModuleFrame';
import type { SyncedUiModule } from '../state/hostApi';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';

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
    centralLabel: 'This device',
    centralReady: true,
    connectionReady: true,
    pendingModuleCount: 0,
  };
}

const NOTES_MOD: SyncedUiModule = {
  id: 'local/notes',
  storage_key: 'local-notes',
  version: '0.1.0',
  ui: {
    assets: 'ui',
    entry: 'ui/index.html',
    routes: [{ path: '/', title: 'Notes', placement: 'sidebar', is_default: true }],
  },
  ui_sha256: 'sha-notes',
  assets_base_url: 'http://local-notes.localhost:17433',
};

describe('navigation state & shell preferences postMessage host bridge', () => {
  it('syncs ride:env + incremental nav-state/preferences updates and routes RPC calls with exact targetOrigin', async () => {
    const setTheme = vi.fn().mockResolvedValue({ theme: 'dark', locale: 'en' });
    const setLocale = vi.fn().mockResolvedValue({ theme: 'dark', locale: 'zh' });
    const navigateApp = vi.fn().mockResolvedValue(undefined);
    const initialNav = makeNavState();

    const { rerender } = render(
      <ModuleFrame
        mod={NOTES_MOD}
        host={{ setTheme, setLocale, navigateApp }}
        themeSnapshot={{ mode: 'light', nativeVibrancy: false }}
        locale="en"
        navigationState={initialNav}
        preferences={{ theme: 'light', locale: 'en' }}
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-local-notes') as HTMLIFrameElement;
    const hostPostSpy = vi.fn();
    const { sdk: guestSdk } = attachModuleFrameGuest(iframe, { onHostPost: hostPostSpy });

    try {
      expect(hostPostSpy).toHaveBeenCalledWith(
        expect.objectContaining({ type: 'ride:env' }),
        'http://local-notes.localhost:17433',
      );

      const seenNav: NavigationStateSnapshot[] = [];
      const unsubNav = guestSdk.navigation.subscribeState?.((s) => seenNav.push(s)) ?? (() => {});
      expect(seenNav).toEqual([initialNav]);

      const updatedNav = makeNavState('mod:local/updated:/');
      rerender(
        <ModuleFrame
          mod={NOTES_MOD}
          host={{ setTheme, setLocale, navigateApp }}
          themeSnapshot={{ mode: 'light', nativeVibrancy: false }}
          locale="en"
          navigationState={updatedNav}
          preferences={{ theme: 'dark', locale: 'zh' }}
        />,
      );

      await waitFor(() => {
        expect(seenNav.at(-1)).toEqual(updatedNav);
      });
      unsubNav();

      const seenPrefs: RideShellPreferences[] = [];
      const unsubPrefs = guestSdk.preferences?.subscribe((p) => seenPrefs.push(p)) ?? (() => {});
      expect(seenPrefs.at(-1)).toEqual({ theme: 'dark', locale: 'zh' });
      unsubPrefs();

      await expect(guestSdk.preferences?.setTheme('dark')).resolves.toEqual({
        theme: 'dark',
        locale: 'en',
      });
      await expect(guestSdk.preferences?.setLocale('zh')).resolves.toEqual({
        theme: 'dark',
        locale: 'zh',
      });
      await guestSdk.navigation.navigateApp('/central/detail');
      expect(setTheme).toHaveBeenCalledWith('dark');
      expect(setLocale).toHaveBeenCalledWith('zh');
      expect(navigateApp).toHaveBeenCalledWith('/central/detail');
    } finally {
      guestSdk.dispose?.();
    }
  });

  it('works non-blockingly in standalone browser tabs and ignores forged ride:env messages', async () => {
    expect(window.parent).toBe(window);
    const standaloneSdk = connectHostBridge();
    try {
      const initialTheme = standaloneSdk.theme.getSnapshot();
      const initialLocale = standaloneSdk.layout.getLocale();
      const prefSpy = vi.fn();
      standaloneSdk.preferences?.subscribe(prefSpy);

      // A cross-origin opener/tab trying to spoof ride:env must be ignored completely.
      window.dispatchEvent(
        new MessageEvent('message', {
          data: {
            type: 'ride:env',
            theme: { mode: initialTheme.mode === 'dark' ? 'light' : 'dark', nativeVibrancy: true },
            locale: initialLocale === 'zh' ? 'en' : 'zh',
            platform: 'ios',
            navigation: makeNavState(),
            preferences: { theme: 'dark', locale: 'zh' },
          },
          origin: 'https://evil.example',
          source: { postMessage: vi.fn() } as unknown as MessageEventSource,
        }),
      );

      expect(standaloneSdk.theme.getSnapshot()).toEqual(initialTheme);
      expect(standaloneSdk.layout.getLocale()).toBe(initialLocale);
      expect(standaloneSdk.layout.getSafeAreaInsets()).toEqual({
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
      });
      expect(standaloneSdk.navigation.getState?.()).toBeNull();
      expect(prefSpy).not.toHaveBeenCalled();
      await expect(standaloneSdk.navigation.navigateApp('/central')).rejects.toThrow(
        'Ride host bridge is not connected',
      );
    } finally {
      standaloneSdk.dispose?.();
    }
  });
});
