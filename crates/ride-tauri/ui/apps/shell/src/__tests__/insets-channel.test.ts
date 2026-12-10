import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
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
    moduleIdentity: { bundle: 'demo', module: 'notes' },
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
      bundle: 'demo',
      module: 'notes',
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
});
