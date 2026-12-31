import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import * as rideSdk from '@ride/sdk';
import { connectHostBridge } from '@ride/sdk';
import { ModuleFrame } from '../components/ModuleFrame';
import { isAllowedRemoteUiUrl, type SyncedUiModule } from '../state/hostApi';
import { installMockParentWindow } from './fixtures/moduleFrameHarness';

function makeMod(module: string): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: module,
    version: '0.1.0',
    ui_sha256: `sha-${module}`,
    origin_url: `http://${module}.localhost:17433`,
    host_role: 'peer',
  };
}

describe('Cross-Origin ModuleFrame & Thin @ride/sdk postMessage Bridge', () => {
  it('mounts a single cross-origin iframe with hardened sandbox attribute and replaces it directly on module switch', () => {
    const modA = makeMod('mod-a');
    const modB = makeMod('mod-b');

    const { rerender } = render(
      <ModuleFrame
        mod={modA}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const frameA = screen.getByTestId('module-frame-iframe-mod-a') as HTMLIFrameElement;
    const sandboxTokens = (frameA.getAttribute('sandbox') ?? '').split(/\s+/);
    expect(sandboxTokens).toEqual(
      expect.arrayContaining(['allow-scripts', 'allow-same-origin', 'allow-forms', 'allow-popups']),
    );
    expect(sandboxTokens).not.toContain('allow-top-navigation');
    expect(sandboxTokens).not.toContain('allow-top-navigation-by-user-activation');
    expect(sandboxTokens).not.toContain('allow-modals');
    expect(frameA.getAttribute('allow')).toBe('clipboard-write; microphone');
    expect(frameA.getAttribute('src')).toBe('http://mod-a.localhost:17433/?v=sha-mod-a');
    expect(frameA.style.backgroundColor).toBe('transparent');
    fireEvent.load(frameA);

    rerender(
      <ModuleFrame
        mod={modB}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );
    expect(screen.queryByTestId('module-frame-iframe-mod-a')).not.toBeInTheDocument();
    expect(screen.getByTestId('module-frame-iframe-mod-b')).toBeInTheDocument();
  });

  it('enforces exact origin checks on ride:ready and ride:rpc, validates preferences, and propagates host errors', async () => {
    const setTheme = vi.fn().mockResolvedValue(undefined);
    const setLocale = vi.fn().mockResolvedValue(undefined);
    const navigateApp = vi.fn().mockResolvedValue(undefined);
    const notesMod = makeMod('esm-notes');

    render(
      <ModuleFrame
        mod={notesMod}
        host={{ setTheme, setLocale, navigateApp }}
        themeSnapshot={{ mode: 'light', nativeVibrancy: true }}
        locale="en"
        preferences={{ theme: 'system', locale: 'system' }}
        shellInfo={{ id: 'tauri', version: '0.1.2-rc.2' }}
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-esm-notes') as HTMLIFrameElement;
    let parentWindow!: Window;
    const postMessageSpy = vi.fn((data: unknown) => {
      window.dispatchEvent(
        new MessageEvent('message', {
          data,
          origin: 'http://tauri.localhost',
          source: parentWindow,
        }),
      );
    });
    const fakeContentWindow = { postMessage: postMessageSpy } as unknown as Window;
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: fakeContentWindow,
    });

    // Wrong-origin ride:ready is ignored.
    window.dispatchEvent(
      new MessageEvent('message', {
        data: { type: 'ride:ready' },
        origin: 'https://evil.example',
        source: fakeContentWindow,
      }),
    );
    expect(postMessageSpy).not.toHaveBeenCalled();

    // Wrong-origin ride:rpc is ignored.
    window.dispatchEvent(
      new MessageEvent('message', {
        data: { type: 'ride:rpc', id: 99, kind: 'navigation:navigateApp', payload: { targetRoute: '/central' } },
        origin: 'https://evil.example',
        source: fakeContentWindow,
      }),
    );
    expect(navigateApp).not.toHaveBeenCalled();

    const parentMock = installMockParentWindow((guestMsg) => {
      window.dispatchEvent(
        new MessageEvent('message', {
          data: guestMsg,
          origin: 'http://esm-notes.localhost:17433',
          source: fakeContentWindow,
        }),
      );
    });
    parentWindow = parentMock.parentWindow;

    const guestSdk = connectHostBridge();
    try {
      expect(postMessageSpy).toHaveBeenCalledWith(
        expect.objectContaining({ type: 'ride:env' }),
        'http://esm-notes.localhost:17433',
      );
      expect(guestSdk.theme.getSnapshot()).toMatchObject({ mode: 'light', nativeVibrancy: true });
      expect(guestSdk.layout.getShellInfo?.()).toEqual({ id: 'tauri', version: '0.1.2-rc.2' });

      // Sequential setTheme + setLocale keep authoritative latest preference state.
      await expect(guestSdk.preferences?.setTheme('dark')).resolves.toEqual({
        theme: 'dark',
        locale: 'system',
      });
      expect(setTheme).toHaveBeenCalledWith('dark');
      await expect(guestSdk.preferences?.setLocale('zh')).resolves.toEqual({
        theme: 'dark',
        locale: 'zh',
      });
      expect(setLocale).toHaveBeenCalledWith('zh');

      // Invalid preferences reject cleanly.
      await expect(
        guestSdk.preferences?.setTheme('bogus' as unknown as rideSdk.ThemePreference),
      ).rejects.toThrow('Invalid theme preference');
      await expect(
        guestSdk.preferences?.setLocale('bogus' as unknown as rideSdk.LocalePreference),
      ).rejects.toThrow('Invalid locale preference');

      // Structured Failure objects reject with `.message` instead of "[object Object]".
      navigateApp.mockRejectedValueOnce({ code: 'internal', message: 'host bridge failed' });
      await expect(guestSdk.navigation.navigateApp('/central')).rejects.toThrow('host bridge failed');
    } finally {
      guestSdk.dispose?.();
      parentMock.restore();
    }
  });

  it('keeps @ride/sdk zero-dependency and free of sandbox pool or host-only exports', () => {
    const sdkPkgPath = path.resolve(import.meta.dirname, '../../../../packages/sdk/package.json');
    const sdkPkg = JSON.parse(fs.readFileSync(sdkPkgPath, 'utf8')) as {
      dependencies?: Record<string, string>;
    };
    expect(sdkPkg.dependencies).toBeUndefined();
    for (const forbidden of [
      'hostApi',
      'isTauriEnvironment',
      'decodeHostEventPayload',
      'attachSandboxChannel',
      'formatSandboxError',
      'SandboxLruPool',
      'createSandboxGuestSdk',
      'createSubPathController',
      'bindChildFrameHashSync',
      'entryRelToAssets',
      'isAllowedRemoteUiUrl',
      'resolveL2ModuleEntry',
      'isCapabilityAllowed',
      'resolveMediaAssetUrl',
    ]) {
      expect(forbidden in rideSdk).toBe(false);
    }
  });

  it('pins isAllowedRemoteUiUrl to the active central origin or local peer capability subdomain and fails closed on invalid central URLs', () => {
    const remoteCentral = 'https://central.example.com:8443';
    expect(isAllowedRemoteUiUrl('https://central.example.com:8443/mods/t/app', 'http://tauri.localhost', remoteCentral)).toBe(true);
    expect(isAllowedRemoteUiUrl('http://ride-std-chat.localhost:41000', 'http://tauri.localhost', remoteCentral)).toBe(true);
    expect(isAllowedRemoteUiUrl('http://127.0.0.1:9999/evil', 'http://tauri.localhost', remoteCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('http://localhost:9999/evil', 'http://tauri.localhost', remoteCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('https://ride-std-chat.localhost:41000', 'http://tauri.localhost', remoteCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('http://ride-std-chat.localhost', 'http://tauri.localhost', remoteCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('https://evil.central.example.com:8443/mods/t/app', 'http://tauri.localhost', remoteCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('https://central.example.com:9443/mods/t/app', 'http://tauri.localhost', remoteCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('http://central.example.com:8443/mods/t/app', 'http://tauri.localhost', remoteCentral)).toBe(false);

    const localCentral = 'http://127.0.0.1:17433';
    expect(isAllowedRemoteUiUrl('http://chat.localhost:17433', 'http://tauri.localhost', localCentral)).toBe(true);
    expect(isAllowedRemoteUiUrl('http://chat.localhost:41000', 'http://tauri.localhost', localCentral)).toBe(true);
    expect(isAllowedRemoteUiUrl('http://127.0.0.1:17433', 'http://tauri.localhost', localCentral)).toBe(true);
    expect(isAllowedRemoteUiUrl('http://127.0.0.1:9999', 'http://tauri.localhost', localCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('http://localhost:17433', 'http://tauri.localhost', localCentral)).toBe(false);
    expect(isAllowedRemoteUiUrl('https://localhost:17433', 'http://tauri.localhost', localCentral)).toBe(false);

    expect(isAllowedRemoteUiUrl('https://central.example.com:8443', 'http://tauri.localhost', 'not-a-valid-url')).toBe(false);
    expect(isAllowedRemoteUiUrl('https://central.example.com:8443', 'http://tauri.localhost', 'ftp://central.example.com')).toBe(false);
  });
});
