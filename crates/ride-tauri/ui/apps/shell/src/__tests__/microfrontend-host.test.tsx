import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import vm from 'node:vm';
import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import * as rideSdk from '@ride/sdk';
import { connectHostBridge } from '@ride/sdk';
import { App } from '../App';
import { ModuleFrame } from '../components/ModuleFrame';
import { handleRideBack } from '../state/backStack';
import { isAllowedRemoteUiUrl, type SyncedUiModule } from '../state/hostApi';
import type { HostBridge } from '../state/hostBridge';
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
    expect(frameA.getAttribute('allow')).toBe('clipboard-write');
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

  it('syncs same-module subPaths bidirectionally with zero iframe reloads and fires onUnconsumedBack on ride:back-ack false', async () => {
    const mod = makeMod('sync-mod');
    const onGuestSubPathChange = vi.fn();
    const onUnconsumedBack = vi.fn();

    const { rerender } = render(
      <ModuleFrame
        mod={mod}
        subPath="/"
        host={{ onGuestSubPathChange, onUnconsumedBack }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-sync-mod') as HTMLIFrameElement;
    let parentWindow!: Window;
    const postToGuest = vi.fn((data: unknown) => {
      window.dispatchEvent(
        new MessageEvent('message', {
          data,
          origin: 'http://tauri.localhost',
          source: parentWindow,
        }),
      );
    });
    const fakeContentWindow = { postMessage: postToGuest } as unknown as Window;
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: fakeContentWindow,
    });

    const parentMock = installMockParentWindow((guestMsg) => {
      window.dispatchEvent(
        new MessageEvent('message', {
          data: guestMsg,
          origin: 'http://sync-mod.localhost:17433',
          source: fakeContentWindow,
        }),
      );
    });
    parentWindow = parentMock.parentWindow;

    let guestSdk!: ReturnType<typeof connectHostBridge>;
    act(() => {
      guestSdk = connectHostBridge();
    });
    try {
      expect(guestSdk.navigation.getSubPath?.()).toBe('/');

      // Guest -> Shell sub-path push keeps the exact same iframe DOM node.
      act(() => {
        guestSdk.navigation.navigateSubPath?.('/sub/a');
      });
      expect(guestSdk.navigation.getSubPath?.()).toBe('/sub/a');
      expect(onGuestSubPathChange).toHaveBeenCalledWith('/sub/a', false);
      expect(screen.getByTestId('module-frame-iframe-sync-mod')).toBe(iframe);

      // Shell -> Guest sub-path sync via rerender keeps the exact same iframe DOM node and updates guest state.
      rerender(
        <ModuleFrame
          mod={mod}
          subPath="/sub/b"
          host={{ onGuestSubPathChange, onUnconsumedBack }}
          themeSnapshot={{ mode: 'light' }}
          locale="en"
        />,
      );
      expect(screen.getByTestId('module-frame-iframe-sync-mod')).toBe(iframe);
      expect(guestSdk.navigation.getSubPath?.()).toBe('/sub/b');
      expect(iframe.getAttribute('src')).toBe('http://sync-mod.localhost:17433/?v=sha-sync-mod');

      // Register a back handler that declines consumption:
      // first two backs consume the internal subPathStack (/sub/b -> /sub/a -> /),
      // and the third at root sends ride:back-ack { consumed: false }, invoking onUnconsumedBack.
      let unregister: (() => void) | undefined;
      act(() => {
        unregister = guestSdk.navigation.registerBackHandler?.(() => false);
      });
      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(guestSdk.navigation.getSubPath?.()).toBe('/sub/a');
      expect(onUnconsumedBack).not.toHaveBeenCalled();

      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(guestSdk.navigation.getSubPath?.()).toBe('/');
      expect(onUnconsumedBack).not.toHaveBeenCalled();

      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(onUnconsumedBack).toHaveBeenCalledTimes(1);
      act(() => {
        unregister?.();
      });
    } finally {
      act(() => {
        guestSdk.dispose?.();
      });
      parentMock.restore();
    }
  });

  const subframeRouterPath = path.resolve(
    import.meta.dirname,
    '../../../../../src/subframe_router.js',
  );
  const subframeRouterSource = fs.readFileSync(subframeRouterPath, 'utf8');
  const nodeRequire = createRequire(import.meta.url);
  const { JSDOM } = nodeRequire('jsdom') as {
    JSDOM: new (
      html: string,
      opts: { url: string; runScripts?: 'dangerously' },
    ) => { window: Window & typeof globalThis };
  };

  function mountInjectedSubframe(iframe: HTMLIFrameElement, initialUrl: string) {
    const childOrigin = new URL(initialUrl).origin;
    const childDom = new JSDOM('<!doctype html><html><body></body></html>', {
      url: initialUrl,
      runScripts: 'dangerously',
    });
    const childWin = childDom.window;
    const nativePushSpy = vi.spyOn(childWin.History.prototype, 'pushState');
    const nativeReplaceSpy = vi.spyOn(childWin.History.prototype, 'replaceState');
    const nativeBackSpy = vi.spyOn(childWin.History.prototype, 'back');

    let parentWindow!: Window;
    const fakeContentWindow = {
      postMessage: (data: unknown) => {
        childWin.dispatchEvent(
          new childWin.MessageEvent('message', {
            data,
            origin: 'http://tauri.localhost',
            source: parentWindow,
          }),
        );
      },
    } as unknown as Window;

    parentWindow = {
      postMessage: (data: unknown) => {
        window.dispatchEvent(
          new MessageEvent('message', {
            data,
            origin: childOrigin,
            source: fakeContentWindow,
          }),
        );
      },
    } as unknown as Window;

    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: fakeContentWindow,
    });

    const locationReplaceSpy = vi.fn();
    const locationProxy = new Proxy({} as Location, {
      get(_target, prop) {
        if (prop === 'replace') return locationReplaceSpy;
        const value = Reflect.get(childWin.location, prop, childWin.location);
        return typeof value === 'function' ? value.bind(childWin.location) : value;
      },
    });

    const winProxy: Window & typeof globalThis = new Proxy(childWin, {
      get(target, prop) {
        if (prop === 'parent' || prop === 'top') return parentWindow;
        if (prop === 'window' || prop === 'self' || prop === 'globalThis') return winProxy;
        if (prop === 'location') return locationProxy;
        const value = Reflect.get(target, prop, target);
        return typeof value === 'function' && !/^[A-Z]/.test(String(prop))
          ? value.bind(target)
          : value;
      },
      set(target, prop, value) {
        return Reflect.set(target, prop, value, target);
      },
    });

    act(() => {
      vm.runInNewContext(subframeRouterSource, {
        window: winProxy,
        document: childWin.document,
        URL: childWin.URL,
        URLSearchParams: childWin.URLSearchParams,
        DOMException: childWin.DOMException,
        queueMicrotask:
          typeof childWin.queueMicrotask === 'function'
            ? childWin.queueMicrotask.bind(childWin)
            : queueMicrotask,
      });
    });

    return {
      childWin,
      parentWindow,
      fakeContentWindow,
      childOrigin,
      nativePushSpy,
      nativeReplaceSpy,
      nativeBackSpy,
      locationReplaceSpy,
      close: () => childWin.close(),
    };
  }

  it('virtualizes BrowserRouter and HashRouter navigation for zero-SDK sub-apps without touching native pushState or back', async () => {
    const mod = makeMod('legacy-app');
    const onGuestSubPathChange = vi.fn();
    const goBack = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <ModuleFrame
        mod={mod}
        subPath="/"
        host={{ onGuestSubPathChange, goBack }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-legacy-app') as HTMLIFrameElement;
    const frame = mountInjectedSubframe(iframe, 'http://legacy-app.localhost:17433/?v=sha-legacy-app');
    try {
      expect(frame.childWin.location.pathname).toBe('/');
      expect(frame.childWin.location.search).toBe('');
      expect(frame.nativePushSpy).toHaveBeenCalledTimes(0);
      expect(frame.nativeBackSpy).toHaveBeenCalledTimes(0);
      expect(frame.nativeReplaceSpy).toHaveBeenCalledTimes(1);

      const popEvents: Array<{ pathname: string; search: string; hash: string; state: unknown }> = [];
      frame.childWin.addEventListener('popstate', (ev) => {
        popEvents.push({
          pathname: frame.childWin.location.pathname,
          search: frame.childWin.location.search,
          hash: frame.childWin.location.hash,
          state: (ev as PopStateEvent).state,
        });
      });

      // Guest BrowserRouter pushState updates iframe location & notifies Host without native pushState or reload.
      act(() => {
        frame.childWin.history.pushState({ page: 2 }, '', '/orders/42?tab=detail');
      });
      expect(frame.childWin.location.pathname).toBe('/orders/42');
      expect(frame.childWin.location.search).toBe('?tab=detail');
      expect(onGuestSubPathChange).toHaveBeenLastCalledWith('/orders/42?tab=detail', false);
      expect(screen.getByTestId('module-frame-iframe-legacy-app')).toBe(iframe);
      expect(frame.nativePushSpy).toHaveBeenCalledTimes(0);

      // Host subPath rerender syncs into childWin via PopStateEvent with zero iframe reloads.
      rerender(
        <ModuleFrame
          mod={mod}
          subPath="/orders/99"
          host={{ onGuestSubPathChange, goBack }}
          themeSnapshot={{ mode: 'light' }}
          locale="en"
        />,
      );
      expect(screen.getByTestId('module-frame-iframe-legacy-app')).toBe(iframe);
      expect(frame.childWin.location.pathname).toBe('/orders/99');
      expect(popEvents[popEvents.length - 1]).toMatchObject({ pathname: '/orders/99', search: '' });

      // Container back unwinds /orders/99 -> /orders/42?tab=detail -> / via ride:router-back.
      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(frame.childWin.location.pathname).toBe('/orders/42');
      expect(frame.childWin.location.search).toBe('?tab=detail');

      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(frame.childWin.location.pathname).toBe('/');
      expect(frame.childWin.location.search).toBe('');

      // Guest history.back() at root delegates to Host goBack without calling native history.back().
      act(() => {
        frame.childWin.history.back();
      });
      await Promise.resolve();
      expect(goBack).toHaveBeenCalledTimes(1);
      expect(frame.nativeBackSpy).toHaveBeenCalledTimes(0);

      // Clicking a hash-route anchor keeps pathname at '/' and encodes __ride_hash for Host.
      const anchor = frame.childWin.document.createElement('a');
      anchor.setAttribute('href', '#/foundry-view?x=1');
      frame.childWin.document.body.appendChild(anchor);
      act(() => {
        anchor.dispatchEvent(
          new frame.childWin.MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }),
        );
      });
      expect(frame.childWin.location.pathname).toBe('/');
      expect(frame.childWin.location.hash).toBe('#/foundry-view?x=1');
      expect(onGuestSubPathChange).toHaveBeenLastCalledWith(
        '/?__ride_hash=%2Ffoundry-view%3Fx%3D1',
        false,
      );
      expect(frame.nativePushSpy).toHaveBeenCalledTimes(0);
    } finally {
      frame.close();
    }

    // Booting a fresh child window from the Host-encoded __ride_hash URL restores hash cleanly at DocumentStart.
    const hashSubPath = '/?__ride_hash=%2Ffoundry-view%3Fx%3D1';
    rerender(
      <ModuleFrame
        mod={mod}
        instanceKey="cold-boot"
        subPath={hashSubPath}
        host={{ onGuestSubPathChange, goBack }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );
    const coldIframe = screen.getByTestId('module-frame-iframe-legacy-app') as HTMLIFrameElement;
    const coldFrame = mountInjectedSubframe(
      coldIframe,
      'http://legacy-app.localhost:17433/?__ride_hash=%2Ffoundry-view%3Fx%3D1&v=sha-legacy-app',
    );
    try {
      expect(coldFrame.childWin.location.pathname).toBe('/');
      expect(coldFrame.childWin.location.search).toBe('');
      expect(coldFrame.childWin.location.hash).toBe('#/foundry-view?x=1');
      expect(coldFrame.nativePushSpy).toHaveBeenCalledTimes(0);
    } finally {
      coldFrame.close();
    }
  });

  it('unwinds legacy SDK modal back handlers before injected subframe router history and then exits container', () => {
    const mod = makeMod('legacy-sdk');
    const onGuestSubPathChange = vi.fn();
    render(
      <ModuleFrame
        mod={mod}
        subPath="/"
        host={{ onGuestSubPathChange }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-legacy-sdk') as HTMLIFrameElement;
    const frame = mountInjectedSubframe(iframe, 'http://legacy-sdk.localhost:17433/?v=sha-legacy-sdk');
    try {
      // Guest pushes route /page-2 -> routerCanBack = true.
      act(() => {
        frame.childWin.history.pushState(null, '', '/page-2');
      });
      expect(frame.childWin.location.pathname).toBe('/page-2');

      // Simulate legacy .oci SDK registering a modal back handler without routeSync.
      let modalOpen = true;
      frame.childWin.addEventListener('message', (ev) => {
        const msg = ev.data as { type?: string };
        if (msg?.type === 'ride:back' && modalOpen) {
          modalOpen = false;
          frame.parentWindow.postMessage({ type: 'ride:back-state', canHandleBack: false }, '*');
        }
      });
      act(() => {
        frame.parentWindow.postMessage({ type: 'ride:ready' }, '*');
        frame.parentWindow.postMessage({ type: 'ride:back-state', canHandleBack: true }, '*');
      });

      // Back #1 closes the legacy SDK modal without popping /page-2.
      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(modalOpen).toBe(false);
      expect(frame.childWin.location.pathname).toBe('/page-2');

      // Back #2 pops /page-2 -> / via ride:router-back.
      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      expect(frame.childWin.location.pathname).toBe('/');

      // Back #3 is unconsumed so the outer container handles it.
      act(() => {
        expect(handleRideBack()).toBe(false);
      });
    } finally {
      frame.close();
    }
  });

  it('adopts full-document <a href> sub-path on ride:router-ready and preserves Forward state without extra ride:env', () => {
    const mod = makeMod('doc-nav');
    const onGuestSubPathChange = vi.fn();
    const { rerender } = render(
      <ModuleFrame
        mod={mod}
        subPath="/"
        host={{ onGuestSubPathChange }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-doc-nav') as HTMLIFrameElement;
    const initialFrame = mountInjectedSubframe(iframe, 'http://doc-nav.localhost:17433/?v=sha-doc-nav');
    try {
      const anchor = initialFrame.childWin.document.createElement('a');
      anchor.setAttribute('href', '/orders/42');
      initialFrame.childWin.document.body.appendChild(anchor);
      act(() => {
        anchor.dispatchEvent(
          new initialFrame.childWin.MouseEvent('click', {
            bubbles: true,
            cancelable: true,
            button: 0,
          }),
        );
      });
      expect(initialFrame.locationReplaceSpy).toHaveBeenCalledWith(
        'http://doc-nav.localhost:17433/orders/42',
      );
    } finally {
      initialFrame.close();
    }

    // Mount the navigated document while Host prop is still '/'; ride:router-ready reports '/orders/42'.
    const navFrame = mountInjectedSubframe(
      iframe,
      'http://doc-nav.localhost:17433/orders/42?v=sha-doc-nav',
    );
    try {
      expect(onGuestSubPathChange).toHaveBeenCalledWith('/orders/42', true);
      expect(navFrame.childWin.location.pathname).toBe('/orders/42');

      // Track messages sent from Host into childWin after initial handshake.
      const hostMsgs: Array<{ type?: string }> = [];
      const origPost = navFrame.fakeContentWindow.postMessage;
      navFrame.fakeContentWindow.postMessage = ((
        data: unknown,
        targetOrigin?: string | WindowPostMessageOptions,
      ) => {
        hostMsgs.push((data ?? {}) as { type?: string });
        if (typeof targetOrigin === 'string') {
          origPost(data, targetOrigin);
        } else {
          origPost(data, targetOrigin);
        }
      }) as Window['postMessage'];

      rerender(
        <ModuleFrame
          mod={mod}
          subPath="/orders/42"
          host={{ onGuestSubPathChange }}
          themeSnapshot={{ mode: 'light' }}
          locale="en"
        />,
      );
      act(() => {
        navFrame.childWin.history.pushState({ step: 2 }, '', '/orders/99');
      });
      rerender(
        <ModuleFrame
          mod={mod}
          subPath="/orders/99"
          host={{ onGuestSubPathChange }}
          themeSnapshot={{ mode: 'light' }}
          locale="en"
        />,
      );
      expect(navFrame.childWin.history.length).toBe(2);
      expect(navFrame.childWin.history.state).toEqual({ step: 2 });

      hostMsgs.length = 0;
      // Host Back -> /orders/42, then Forward -> /orders/99.
      rerender(
        <ModuleFrame
          mod={mod}
          subPath="/orders/42"
          host={{ onGuestSubPathChange }}
          themeSnapshot={{ mode: 'light' }}
          locale="en"
        />,
      );
      expect(navFrame.childWin.location.pathname).toBe('/orders/42');

      rerender(
        <ModuleFrame
          mod={mod}
          subPath="/orders/99"
          host={{ onGuestSubPathChange }}
          themeSnapshot={{ mode: 'light' }}
          locale="en"
        />,
      );
      expect(navFrame.childWin.location.pathname).toBe('/orders/99');
      expect(navFrame.childWin.history.state).toEqual({ step: 2 });
      expect(navFrame.childWin.history.length).toBe(2);
      expect(hostMsgs.filter((m) => m.type === 'ride:env')).toHaveLength(0);
    } finally {
      navFrame.close();
    }
  });

  it('ignores stale reqId or inactive back-ack and resets sdkCanBackRef across legacy reloads', () => {
    const mod = makeMod('ack-guard');
    const onUnconsumedBack = vi.fn();
    const { rerender } = render(
      <ModuleFrame
        mod={mod}
        subPath="/"
        active={true}
        host={{ onUnconsumedBack }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-ack-guard') as HTMLIFrameElement;
    const received: Array<{ type?: string; reqId?: number }> = [];
    const fakeContentWindow = {
      postMessage: (data: unknown) => {
        received.push((data ?? {}) as { type?: string; reqId?: number });
      },
    } as unknown as Window;
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: fakeContentWindow,
    });
    const emitFromGuest = (data: unknown) => {
      window.dispatchEvent(
        new MessageEvent('message', {
          data,
          origin: mod.origin_url,
          source: fakeContentWindow,
        }),
      );
    };

    act(() => {
      emitFromGuest({ type: 'ride:ready' });
      emitFromGuest({ type: 'ride:back-state', canHandleBack: true });
    });

    // Trigger back -> captures active reqId.
    act(() => {
      expect(handleRideBack()).toBe(true);
    });
    const backMsg = received.find((m) => m.type === 'ride:back');
    expect(typeof backMsg?.reqId).toBe('number');

    // Stale reqId must not invoke onUnconsumedBack.
    act(() => {
      emitFromGuest({
        type: 'ride:back-ack',
        reqId: (backMsg!.reqId ?? 0) + 999,
        source: 'sdk',
        consumed: false,
      });
    });
    expect(onUnconsumedBack).not.toHaveBeenCalled();

    // Inactive frame must not invoke onUnconsumedBack or post ride:router-back.
    rerender(
      <ModuleFrame
        mod={mod}
        subPath="/"
        active={false}
        host={{ onUnconsumedBack }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );
    received.length = 0;
    act(() => {
      emitFromGuest({
        type: 'ride:back-ack',
        reqId: backMsg!.reqId,
        source: 'sdk',
        consumed: false,
        routerCanBack: true,
      });
    });
    expect(onUnconsumedBack).not.toHaveBeenCalled();
    expect(received.some((m) => m.type === 'ride:router-back')).toBe(false);

    // Re-activate and trigger legacy reload (no routeSync) via Host subPath change -> resets sdkCanBackRef.
    rerender(
      <ModuleFrame
        mod={mod}
        subPath="/next"
        active={true}
        host={{ onUnconsumedBack }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );
    act(() => {
      expect(handleRideBack()).toBe(false);
    });
  });

  it('calls RideAndroidEntryHost.moveToBack on unconsumed dedicatedEntry back-ack', async () => {
    const win = window as Window & {
      RideAndroidEntryHost?: {
        entryContextJson: () => string;
        invoke: (reqId: number, method: string, argsJson: string) => void;
        subscribeHostEvents: () => void;
        updateTaskTitle: (title: string) => void;
        moveToBack: () => void;
      };
      __rideOnEntryRpcResult?: (reqId: number, ok: boolean, payloadJson: string) => void;
      __rideOnEntryHostEvent?: (frameJson: string) => void;
      __rideHandleBack?: () => boolean;
    };
    const moveToBack = vi.fn();
    const entryMod: SyncedUiModule = {
      id: 'local/entry-mod',
      storage_key: 'local_entry-mod',
      version: '0.1.0',
      ui_sha256: 'sha-entry',
      origin_url: 'http://entry-mod.localhost:41234',
      host_role: 'peer',
      title: 'Entry',
    };
    const bridge: HostBridge = {
      stateLoad: async () => ({ theme: 'light', locale: 'en' }),
      statePatch: async (patch) => ({ theme: 'light', locale: 'en', ...patch }),
      centralsLoad: async () => ({
        centrals: [{ url: 'http://127.0.0.1:17433', token: 'tok', last_used: '2027-01-01' }],
        current: 'http://127.0.0.1:17433',
        token: 'tok',
      }),
      bootStatus: async () => ({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        ui_modules: [entryMod],
        modules: [],
      }),
      centralSwitch: async (url) => ({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url,
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      }),
      centralForget: async () => [],
      moduleInstallUrl: async (id) => ({ id, version: '0.1.0', enabled: true }),
      moduleInstallBytes: async () => ({ id: '', version: '0.1.0', enabled: true }),
      moduleSetEnabled: async (id, enabled) => ({ id, version: '0.1.0', enabled }),
      modulesList: async () => [],
      uiModulesList: async () => [entryMod],
      moduleWebTarget: async (id) => (id === entryMod.id ? entryMod : null),
      permissionsPending: async () => [],
      permissionResolve: async () => true,
      syncModules: async () => ({ phase: 'ready', module_count: 1, ui_module_count: 1 }),
      subscribeHostEvents: async () => {},
      pickModuleArchive: async () => null,
    };

    const prevEntry = win.RideAndroidEntryHost;
    win.RideAndroidEntryHost = {
      entryContextJson: () =>
        JSON.stringify({
          slotIndex: 0,
          centralKey: 'http://127.0.0.1:17433',
          moduleId: entryMod.id,
          initialSubPath: '/',
          title: 'Entry',
        }),
      invoke: () => {},
      subscribeHostEvents: () => {},
      updateTaskTitle: () => {},
      moveToBack,
    };
    try {
      render(<App bridge={bridge} />);
      const iframe = (await waitFor(() =>
        screen.getByTestId('module-frame-iframe-local_entry-mod'),
      )) as HTMLIFrameElement;

      const sentToGuest: Array<{ type?: string; reqId?: number }> = [];
      const fakeContentWindow = {
        postMessage: (data: unknown) => {
          sentToGuest.push((data ?? {}) as { type?: string; reqId?: number });
        },
      } as unknown as Window;
      Object.defineProperty(iframe, 'contentWindow', {
        configurable: true,
        value: fakeContentWindow,
      });

      const emitFromGuest = (data: unknown) => {
        window.dispatchEvent(
          new MessageEvent('message', {
            data,
            origin: entryMod.origin_url,
            source: fakeContentWindow,
          }),
        );
      };

      act(() => {
        emitFromGuest({ type: 'ride:ready', routeSync: true });
        emitFromGuest({ type: 'ride:back-state', canHandleBack: true });
      });
      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      const reqId = sentToGuest.find((m) => m.type === 'ride:back')?.reqId;
      expect(typeof reqId).toBe('number');
      act(() => {
        emitFromGuest({ type: 'ride:back-ack', reqId, source: 'sdk', consumed: false });
      });
      expect(moveToBack).toHaveBeenCalledTimes(1);
    } finally {
      if (prevEntry) {
        win.RideAndroidEntryHost = prevEntry;
      } else {
        delete win.RideAndroidEntryHost;
      }
      delete win.__rideHandleBack;
    }
  });
});
