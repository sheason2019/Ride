import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
  applyRemainingInsets,
  createSandboxClientSdk,
  normalizeSystemInsets,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxLayoutMeta,
  type SystemInsets,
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

function makeFakeIframe(): HTMLIFrameElement {
  return {
    contentWindow: {
      postMessage: vi.fn((data: unknown, _targetOrigin: string, transfer?: Transferable[]) => {
        const transferredPort = (transfer?.[0] as MessagePort) ?? null;
        window.dispatchEvent(
          new MessageEvent('message', {
            data,
            ports: transferredPort ? [transferredPort] : [],
          }),
        );
      }),
    },
  } as unknown as HTMLIFrameElement;
}

describe('normalizeSystemInsets', () => {
  it('normalizes negative and non-finite inputs to zero', () => {
    expect(
      normalizeSystemInsets({ top: -5, right: Number.NaN, bottom: 12, left: Infinity, ime: -1 }),
    ).toEqual({ top: 0, right: 0, bottom: 12, left: 0, ime: 0 });
  });
});

describe('read-only sandbox insets channel (zero DOM injection)', () => {
  it('delivers insets, windowChromeTop, and theme metadata without mutating documentElement', async () => {
    const root = document.documentElement;
    root.removeAttribute('style');
    root.removeAttribute('data-theme');
    root.removeAttribute('data-native-vibrancy');
    root.removeAttribute('data-glass-tier');
    root.removeAttribute('data-keyboard-animating');
    root.className = '';

    const initial: SystemInsets = { top: 0, right: 6, bottom: 18, left: 0, ime: 0 };
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: makeFakeIframe(),
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      insets: initial,
      windowChromeTop: 36,
      onRequest: vi.fn().mockResolvedValue(null),
    });
    const clientSdk = await sdkPromise;

    // Pure read-only: ZERO DOM mutations on init
    expect(root.getAttribute('style')).toBeNull();
    expect(root.getAttribute('data-theme')).toBeNull();
    expect(root.getAttribute('data-native-vibrancy')).toBeNull();
    expect(root.getAttribute('data-glass-tier')).toBeNull();
    expect(root.className).toBe('');

    expect(clientSdk.layout.getSafeAreaInsets()).toEqual({
      top: 0,
      right: 6,
      bottom: 18,
      left: 0,
    });
    expect(clientSdk.layout.getKeyboardHeight()).toBe(0);
    expect(clientSdk.layout.getWindowChromeTop()).toBe(36);
    expect(clientSdk.layout.isKeyboardAnimating()).toBe(false);

    const settled: Array<{ insets: SystemInsets; meta: SandboxLayoutMeta }> = [];
    const frames: Array<{ insets: SystemInsets; meta: SandboxLayoutMeta }> = [];
    const unsubSettled = clientSdk.layout.subscribeInsets((insets, meta) =>
      settled.push({ insets, meta }),
    );
    const unsubFrames = clientSdk.layout.subscribeInsets(
      (insets, meta) => frames.push({ insets, meta }),
      { includeAnimationFrames: true },
    );

    expect(settled).toEqual([
      { insets: initial, meta: { windowChromeTop: 36, keyboardAnimating: false } },
    ]);
    expect(frames).toEqual([
      { insets: initial, meta: { windowChromeTop: 36, keyboardAnimating: false } },
    ]);

    // Theme push stays read-only and leaves documentElement untouched
    channel.pushTheme({ mode: 'dark', nativeVibrancy: true, glassTier: 'native-vibrancy' });
    await waitFor(() => {
      expect(clientSdk.theme.getSnapshot().mode).toBe('dark');
    });
    expect(root.getAttribute('data-theme')).toBeNull();
    expect(root.getAttribute('style')).toBeNull();

    // Per-frame animating pushes go only to includeAnimationFrames subscribers
    channel.pushInsets({ ...initial, ime: 140 }, true, 36);
    await waitFor(() => {
      expect(clientSdk.layout.getKeyboardHeight()).toBe(140);
    });
    expect(clientSdk.layout.isKeyboardAnimating()).toBe(true);
    expect(root.hasAttribute('data-keyboard-animating')).toBe(false);
    expect(settled).toHaveLength(1);
    expect(frames).toHaveLength(2);

    // Settle triggers settled listeners once
    channel.pushInsets({ ...initial, ime: 300 }, false, 0);
    await waitFor(() => {
      expect(settled).toHaveLength(2);
    });
    expect(settled[1]).toEqual({
      insets: { ...initial, ime: 300 },
      meta: { windowChromeTop: 0, keyboardAnimating: false },
    });
    expect(clientSdk.layout.getWindowChromeTop()).toBe(0);

    // Explicit opt-in DOM helper still works when a module calls it directly
    const el = document.createElement('div');
    applyRemainingInsets({ top: 1, right: 2, bottom: 3, left: 4, ime: 5 }, el, true, 36);
    expect(el.style.getPropertyValue('--inset-top')).toBe('1px');
    expect(el.style.getPropertyValue('--ride-window-chrome-top')).toBe('36px');
    expect(el.hasAttribute('data-keyboard-animating')).toBe(true);
    applyRemainingInsets({ top: 9, right: 0, bottom: 0, left: 0, ime: 0 }, el);
    expect(el.style.getPropertyValue('--ride-window-chrome-top')).toBe('36px');
    expect(el.hasAttribute('data-keyboard-animating')).toBe(true);
    applyRemainingInsets({ top: 9, right: 0, bottom: 0, left: 0, ime: 0 }, el, false, 0);
    expect(el.style.getPropertyValue('--ride-window-chrome-top')).toBe('0px');
    expect(el.hasAttribute('data-keyboard-animating')).toBe(false);

    unsubSettled();
    unsubFrames();
    channel.dispose();
  });
});
