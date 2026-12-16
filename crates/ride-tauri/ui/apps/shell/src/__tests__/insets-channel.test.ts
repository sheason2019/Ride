import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
  applyRemainingInsets,
  attachSandboxChannel,
  computeRemainingInsets,
  createSandboxClientSdk,
  normalizeSystemInsets,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SystemInsets,
} from '@ride/sdk';

function makeTheme(): RideThemeSnapshot {
  return { mode: 'light', nativeVibrancy: false, tokens: { '--md-sys-color-primary': '#6750a4' } };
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

const RAW: SystemInsets = { top: 32, right: 10, bottom: 24, left: 12, ime: 280 };

describe('computeRemainingInsets', () => {
  it('subtracts the box distance from every edge and passes IME through whole', () => {
    // Box inset from the window edges by top 32 / left 12 / right 40 / bottom 100:
    // top and left fully consumed by chrome above/beside, right/bottom partial.
    const remaining = computeRemainingInsets(
      RAW,
      { top: 32, left: 12, right: 360, bottom: 740 },
      400,
      840,
    );
    expect(remaining).toEqual({ top: 0, right: 0, bottom: 0, left: 0, ime: 280 });
  });

  it('keeps the full raw edge for a full-bleed box', () => {
    const remaining = computeRemainingInsets(
      RAW,
      { top: 0, left: 0, right: 400, bottom: 840 },
      400,
      840,
    );
    expect(remaining).toEqual(RAW);
  });

  it('clamps at zero when chrome consumed more than the raw inset', () => {
    const remaining = computeRemainingInsets(
      RAW,
      { top: 500, left: 500, right: 380, bottom: 800 },
      400,
      840,
    );
    expect(remaining.top).toBe(0);
    expect(remaining.left).toBe(0);
    expect(remaining.right).toBe(0);
    expect(remaining.bottom).toBe(0);
    expect(remaining.ime).toBe(280);
  });

  it('never exceeds the raw edge when the box extends past the right/bottom viewport edges', () => {
    // Mid slide-in from the right/bottom: rect.right/rect.bottom overshoot
    // the viewport, so the edge distance is negative and must not inflate
    // the remainder beyond the raw inset.
    const remaining = computeRemainingInsets(
      RAW,
      { top: 0, left: 120, right: 520, bottom: 940 },
      400,
      840,
    );
    expect(remaining.right).toBe(RAW.right);
    expect(remaining.bottom).toBe(RAW.bottom);
    expect(remaining.top).toBe(RAW.top);
    expect(remaining.left).toBe(0);
  });

  it('clamps negative top/left distances so the remainder stays at the raw edge', () => {
    const remaining = computeRemainingInsets(
      RAW,
      { top: -60, left: -30, right: 400, bottom: 840 },
      400,
      840,
    );
    expect(remaining.top).toBe(RAW.top);
    expect(remaining.left).toBe(RAW.left);
    expect(remaining.right).toBe(RAW.right);
    expect(remaining.bottom).toBe(RAW.bottom);
  });

  it('keeps every edge within [0, raw] for a box measured fully off-viewport', () => {
    const remaining = computeRemainingInsets(
      RAW,
      { top: -200, left: 500, right: 900, bottom: 1040 },
      400,
      840,
    );
    for (const edge of ['top', 'right', 'bottom', 'left'] as const) {
      expect(remaining[edge]).toBeGreaterThanOrEqual(0);
      expect(remaining[edge]).toBeLessThanOrEqual(RAW[edge]);
    }
    expect(remaining.top).toBe(RAW.top);
    expect(remaining.right).toBe(RAW.right);
    expect(remaining.bottom).toBe(RAW.bottom);
    expect(remaining.left).toBe(0);
    expect(remaining.ime).toBe(RAW.ime);
  });

  it('normalizes negative and non-finite components to zero', () => {
    expect(normalizeSystemInsets({ top: -4, right: Number.NaN, ime: Infinity })).toEqual({
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
      ime: 0,
    });
    expect(normalizeSystemInsets(undefined)).toEqual({
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
      ime: 0,
    });
  });
});

describe('ride:insets sandbox channel', () => {
  it('delivers init insets, applies pushes to :root vars, and survives theme pushes', async () => {
    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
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

    const initial: SystemInsets = { top: 0, right: 6, bottom: 18, left: 0, ime: 0 };
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      locale: 'en',
      insets: initial,
      onRequest: vi.fn().mockResolvedValue(null),
    });
    const clientSdk = await sdkPromise;

    // Init payload carries the first frame; layout reads it back, not zeros.
    expect(clientSdk.layout.getSafeAreaInsets()).toEqual({
      top: 0,
      right: 6,
      bottom: 18,
      left: 0,
    });
    expect(clientSdk.layout.getKeyboardHeight()).toBe(0);
    const root = document.documentElement;
    expect(root.style.getPropertyValue('--inset-bottom')).toBe('18px');
    expect(root.style.getPropertyValue('--ride-raw-inset-right')).toBe('6px');
    expect(root.style.getPropertyValue('--keyboard-height')).toBe('0px');

    const seen: SystemInsets[] = [];
    const unsubscribe = clientSdk.layout.subscribeInsets((insets) => seen.push(insets));
    expect(seen).toEqual([initial]);

    const withKeyboard: SystemInsets = { top: 0, right: 6, bottom: 18, left: 0, ime: 300 };
    channel.pushInsets(withKeyboard);
    await waitFor(() => {
      expect(clientSdk.layout.getKeyboardHeight()).toBe(300);
      expect(root.style.getPropertyValue('--keyboard-height')).toBe('300px');
    });
    expect(seen).toEqual([initial, withKeyboard]);

    // A duplicate push is deduped guest-side (no spurious notifications).
    channel.pushInsets(withKeyboard);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(seen).toHaveLength(2);

    // Theme pushes carry inset expressions in the snapshot; the pushed
    // remaining values must still win afterwards.
    channel.pushTheme({
      mode: 'dark',
      nativeVibrancy: false,
      tokens: {
        '--md-sys-color-primary': '#d0bcff',
        '--inset-bottom': 'var(--ride-raw-inset-bottom)',
        '--keyboard-height': '0px',
      },
    });
    await waitFor(() => {
      expect(root.getAttribute('data-theme')).toBe('dark');
    });
    expect(root.style.getPropertyValue('--inset-bottom')).toBe('18px');
    expect(root.style.getPropertyValue('--keyboard-height')).toBe('300px');
    expect(clientSdk.layout.getSafeAreaInsets().bottom).toBe(18);

    unsubscribe();
    channel.pushInsets({ ...withKeyboard, ime: 0 });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(seen).toHaveLength(2);
    expect(clientSdk.layout.getKeyboardHeight()).toBe(0);

    channel.dispose();
  });

  it('forwards per-frame animating pushes to CSS vars + marker without notifying listeners until settle', async () => {
    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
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

    const initial: SystemInsets = { top: 0, right: 0, bottom: 16, left: 0, ime: 0 };
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      locale: 'en',
      insets: initial,
      onRequest: vi.fn().mockResolvedValue(null),
    });
    const clientSdk = await sdkPromise;
    const root = document.documentElement;
    root.removeAttribute('data-keyboard-animating');

    const seen: SystemInsets[] = [];
    const unsubscribe = clientSdk.layout.subscribeInsets((insets) => seen.push(insets));
    expect(seen).toEqual([initial]);

    // Native animation frames: CSS vars follow 1:1 and the root carries
    // the animating marker (dock transitions disable themselves), but
    // React listeners stay silent until settle.
    channel.pushInsets({ ...initial, ime: 140 }, undefined, true);
    await waitFor(() => {
      expect(root.style.getPropertyValue('--keyboard-height')).toBe('140px');
    });
    expect(root.hasAttribute('data-keyboard-animating')).toBe(true);
    expect(clientSdk.layout.getKeyboardHeight()).toBe(140);
    expect(seen).toEqual([initial]);

    channel.pushInsets({ ...initial, ime: 300 }, undefined, true);
    await waitFor(() => {
      expect(root.style.getPropertyValue('--keyboard-height')).toBe('300px');
    });
    expect(seen).toEqual([initial]);

    // Settle: same final height, animating flips off — marker clears and
    // listeners hear the final insets exactly once.
    channel.pushInsets({ ...initial, ime: 300 }, undefined, false);
    await waitFor(() => {
      expect(seen).toEqual([initial, { ...initial, ime: 300 }]);
    });
    expect(root.hasAttribute('data-keyboard-animating')).toBe(false);

    channel.pushInsets({ ...initial, ime: 300 }, undefined, false);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(seen).toHaveLength(2);

    // Direct application: the marker param mirrors host state, and an
    // undefined param (theme re-apply) leaves it untouched.
    const el = document.createElement('div');
    applyRemainingInsets(initial, el, undefined, true);
    expect(el.hasAttribute('data-keyboard-animating')).toBe(true);
    applyRemainingInsets(initial, el);
    expect(el.hasAttribute('data-keyboard-animating')).toBe(true);
    applyRemainingInsets(initial, el, undefined, false);
    expect(el.hasAttribute('data-keyboard-animating')).toBe(false);

    unsubscribe();
    channel.dispose();
  });

  it('carries keyboardAnimating in the init payload so a mid-animation cold load starts marked', async () => {
    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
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

    const initial: SystemInsets = { top: 0, right: 0, bottom: 16, left: 0, ime: 180 };
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      locale: 'en',
      insets: initial,
      keyboardAnimating: true,
      onRequest: vi.fn().mockResolvedValue(null),
    });
    const clientSdk = await sdkPromise;
    const root = document.documentElement;

    // The guest boots already marked animating (dock transition off,
    // following native frames 1:1) instead of missing the frame until
    // the next settled push.
    expect(root.hasAttribute('data-keyboard-animating')).toBe(true);
    expect(clientSdk.layout.getKeyboardHeight()).toBe(180);
    root.removeAttribute('data-keyboard-animating');
    channel.dispose();
  });

  it('delivers chromeTop at init and on pushes, writing --ride-chrome-top without touching SystemInsets', async () => {
    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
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

    const initial: SystemInsets = { top: 24, right: 0, bottom: 12, left: 0, ime: 0 };
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      locale: 'en',
      insets: initial,
      chromeTop: 72,
      onRequest: vi.fn().mockResolvedValue(null),
    });
    const clientSdk = await sdkPromise;
    const root = document.documentElement;

    expect(root.style.getPropertyValue('--ride-chrome-top')).toBe('72px');
    expect(clientSdk.layout.getSafeAreaInsets()).toEqual({
      top: 24,
      right: 0,
      bottom: 12,
      left: 0,
    });

    const seen: SystemInsets[] = [];
    const unsubscribe = clientSdk.layout.subscribeInsets((insets) => seen.push(insets));
    expect(seen).toEqual([initial]);

    // Same insets, new chromeTop: the CSS variable updates and listeners
    // are notified exactly once.
    channel.pushInsets(initial, 120);
    await waitFor(() => {
      expect(root.style.getPropertyValue('--ride-chrome-top')).toBe('120px');
    });
    expect(seen).toEqual([initial, initial]);

    channel.pushInsets(initial, 120);
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(seen).toHaveLength(2);

    // A push without chromeTop keeps the last known FAB-row height.
    channel.pushInsets({ ...initial, ime: 10 });
    await waitFor(() => {
      expect(root.style.getPropertyValue('--keyboard-height')).toBe('10px');
    });
    expect(root.style.getPropertyValue('--ride-chrome-top')).toBe('120px');

    unsubscribe();
    channel.dispose();

    // Direct application: chromeTop is independent of the inset values.
    const el = document.createElement('div');
    applyRemainingInsets({ top: 1, right: 2, bottom: 3, left: 4, ime: 5 }, el, 96);
    expect(el.style.getPropertyValue('--inset-top')).toBe('1px');
    expect(el.style.getPropertyValue('--ride-chrome-top')).toBe('96px');
    applyRemainingInsets({ top: 9, right: 0, bottom: 0, left: 0, ime: 0 }, el);
    expect(el.style.getPropertyValue('--ride-chrome-top')).toBe('96px');
  });
});
