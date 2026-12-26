import { describe, expect, it } from 'vitest';
import {
  applyRemainingInsets,
  connectHostBridge,
  normalizeSystemInsets,
  type HostLayoutMeta,
  type HostToModuleMessage,
  type SystemInsets,
} from '@ride/sdk';
import { installMockParentWindow } from './fixtures/moduleFrameHarness';

describe('normalizeSystemInsets', () => {
  it('normalizes negative and non-finite inputs to zero', () => {
    expect(
      normalizeSystemInsets({ top: -5, right: Number.NaN, bottom: 12, left: Infinity, ime: -1 }),
    ).toEqual({ top: 0, right: 0, bottom: 12, left: 0, ime: 0 });
  });
});

describe('read-only host bridge insets channel (zero DOM injection)', () => {
  it('delivers insets, windowChromeTop, and theme metadata over postMessage without mutating documentElement', () => {
    const root = document.documentElement;
    root.removeAttribute('style');
    root.removeAttribute('data-theme');
    root.removeAttribute('data-native-vibrancy');
    root.removeAttribute('data-glass-tier');
    root.removeAttribute('data-keyboard-animating');
    root.className = '';

    const parentMock = installMockParentWindow(() => {});
    const dispatchFromHost = (
      message: HostToModuleMessage,
      origin = 'http://tauri.localhost',
      source: MessageEventSource = parentMock.parentWindow,
    ): void => {
      window.dispatchEvent(new MessageEvent('message', { data: message, origin, source }));
    };

    const guestSdk = connectHostBridge();
    try {
      // Non-parent source ride:env is ignored even when embedded.
      dispatchFromHost(
        {
          type: 'ride:env',
          theme: { mode: 'dark', nativeVibrancy: true },
          locale: 'zh',
          platform: 'ios',
          insets: { top: 99, right: 0, bottom: 0, left: 0, ime: 0 },
        },
        'http://tauri.localhost',
        {} as Window,
      );
      expect(guestSdk.layout.getSafeAreaInsets().top).toBe(0);

      const initial: SystemInsets = { top: 0, right: 6, bottom: 18, left: 0, ime: 0 };
      dispatchFromHost({
        type: 'ride:env',
        theme: { mode: 'light', nativeVibrancy: false },
        locale: 'en',
        platform: 'android',
        insets: initial,
        windowChromeTop: 36,
        keyboardAnimating: false,
      });

      // Pure read-only: ZERO DOM mutations on init
      expect(root.getAttribute('style')).toBeNull();
      expect(root.getAttribute('data-theme')).toBeNull();
      expect(root.getAttribute('data-native-vibrancy')).toBeNull();
      expect(root.getAttribute('data-glass-tier')).toBeNull();
      expect(root.className).toBe('');

      expect(guestSdk.layout.getSafeAreaInsets()).toEqual({
        top: 0,
        right: 6,
        bottom: 18,
        left: 0,
      });
      expect(guestSdk.layout.getKeyboardHeight()).toBe(0);
      expect(guestSdk.layout.getWindowChromeTop()).toBe(36);
      expect(guestSdk.layout.isKeyboardAnimating()).toBe(false);

      const settled: Array<{ insets: SystemInsets; meta: HostLayoutMeta }> = [];
      const frames: Array<{ insets: SystemInsets; meta: HostLayoutMeta }> = [];
      const unsubSettled = guestSdk.layout.subscribeInsets((insets, meta) =>
        settled.push({ insets, meta }),
      );
      const unsubFrames = guestSdk.layout.subscribeInsets(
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
      dispatchFromHost({
        type: 'ride:theme',
        theme: { mode: 'dark', nativeVibrancy: true, glassTier: 'native-vibrancy' },
      });
      expect(guestSdk.theme.getSnapshot().mode).toBe('dark');
      expect(root.getAttribute('data-theme')).toBeNull();
      expect(root.getAttribute('style')).toBeNull();

      // Spoofed-origin and non-parent-source messages after ride:env are ignored
      dispatchFromHost(
        {
          type: 'ride:theme',
          theme: { mode: 'light', nativeVibrancy: false },
        },
        'https://evil.example',
      );
      dispatchFromHost(
        {
          type: 'ride:theme',
          theme: { mode: 'light', nativeVibrancy: false },
        },
        'http://tauri.localhost',
        {} as Window,
      );
      expect(guestSdk.theme.getSnapshot().mode).toBe('dark');

      // Per-frame animating pushes go only to includeAnimationFrames subscribers
      dispatchFromHost({
        type: 'ride:insets',
        insets: { ...initial, ime: 140 },
        keyboardAnimating: true,
        windowChromeTop: 36,
      });
      expect(guestSdk.layout.getKeyboardHeight()).toBe(140);
      expect(guestSdk.layout.isKeyboardAnimating()).toBe(true);
      expect(root.hasAttribute('data-keyboard-animating')).toBe(false);
      expect(settled).toHaveLength(1);
      expect(frames).toHaveLength(2);

      // Settle triggers settled listeners once
      dispatchFromHost({
        type: 'ride:insets',
        insets: { ...initial, ime: 300 },
        keyboardAnimating: false,
        windowChromeTop: 0,
      });
      expect(settled).toHaveLength(2);
      expect(settled[1]).toEqual({
        insets: { ...initial, ime: 300 },
        meta: { windowChromeTop: 0, keyboardAnimating: false },
      });
      expect(guestSdk.layout.getWindowChromeTop()).toBe(0);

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
    } finally {
      guestSdk.dispose?.();
      parentMock.restore();
    }
  });

  it('supports pulling insets via layout:getInsets postMessage RPC', async () => {
    const sent: unknown[] = [];
    const parentMock = installMockParentWindow((msg) => {
      sent.push(msg);
      const data = msg as { type?: string; id?: number; kind?: string };
      if (data?.type === 'ride:rpc' && data.kind === 'layout:getInsets' && typeof data.id === 'number') {
        window.dispatchEvent(
          new MessageEvent('message', {
            data: {
              type: 'ride:rpc-result',
              id: data.id,
              ok: true,
              result: {
                insets: { top: 44, right: 0, bottom: 20, left: 0, ime: 0 },
                keyboardAnimating: false,
                windowChromeTop: 0,
              },
            } satisfies HostToModuleMessage,
            origin: 'http://tauri.localhost',
            source: parentMock.parentWindow,
          }),
        );
      }
    });

    const guestSdk = connectHostBridge();
    try {
      window.dispatchEvent(
        new MessageEvent('message', {
          data: {
            type: 'ride:env',
            theme: { mode: 'light' },
            locale: 'zh',
            platform: 'android',
            insets: { top: 0, right: 0, bottom: 0, left: 0, ime: 0 },
          } satisfies HostToModuleMessage,
          origin: 'http://tauri.localhost',
          source: parentMock.parentWindow,
        }),
      );

      const pulled = await guestSdk.layout.requestInsets?.();
      expect(pulled).toEqual({ top: 44, right: 0, bottom: 20, left: 0, ime: 0 });
      expect(guestSdk.layout.getSafeAreaInsets()).toEqual({
        top: 44,
        right: 0,
        bottom: 20,
        left: 0,
      });
      expect(
        sent.some((m) => {
          const msg = m as { type?: string; kind?: string };
          return msg.type === 'ride:rpc' && msg.kind === 'layout:getInsets';
        }),
      ).toBe(true);
    } finally {
      guestSdk.dispose?.();
      parentMock.restore();
    }
  });
});
