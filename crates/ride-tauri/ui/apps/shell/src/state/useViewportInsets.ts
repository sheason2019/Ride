import { useEffect, useLayoutEffect, useSyncExternalStore } from 'react';
import type { SystemInsets } from '@ride/sdk';
import { hostApi, isTauriEnvironment } from './hostApi';

const ZERO_INSETS: SystemInsets = { top: 0, right: 0, bottom: 0, left: 0, ime: 0 };

interface RideAndroidInsetsGlobal {
  insetsJson?: () => string;
}

function toNonNegativeNumber(value: unknown): number {
  const num = Number(value ?? 0);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

function normalizeInsets(raw: unknown): SystemInsets | null {
  if (!raw || typeof raw !== 'object') return null;
  const detail = raw as Partial<SystemInsets>;
  return {
    top: toNonNegativeNumber(detail.top),
    right: toNonNegativeNumber(detail.right),
    bottom: toNonNegativeNumber(detail.bottom),
    left: toNonNegativeNumber(detail.left),
    ime: toNonNegativeNumber(detail.ime),
  };
}

function sameInsets(a: SystemInsets, b: SystemInsets): boolean {
  return (
    a.top === b.top &&
    a.right === b.right &&
    a.bottom === b.bottom &&
    a.left === b.left &&
    a.ime === b.ime
  );
}

function hasAnyAndroidBridge(): boolean {
  if (typeof window === 'undefined') return false;
  const win = window as unknown as {
    RideAndroid?: RideAndroidInsetsGlobal;
    RideAndroidBridge?: RideAndroidInsetsGlobal;
  };
  return Boolean(win.RideAndroid?.insetsJson || win.RideAndroidBridge?.insetsJson);
}

function readAndroidBridgeInsets(): SystemInsets | null {
  if (typeof window === 'undefined') return null;
  const win = window as unknown as {
    RideAndroid?: RideAndroidInsetsGlobal;
    RideAndroidBridge?: RideAndroidInsetsGlobal;
  };
  try {
    const rawJson = win.RideAndroid?.insetsJson?.() ?? win.RideAndroidBridge?.insetsJson?.();
    if (!rawJson) return null;
    return normalizeInsets(JSON.parse(rawJson));
  } catch {
    return null;
  }
}

function applyCssInsets(insets: SystemInsets) {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  root.style.setProperty('--safe-area-top', `${insets.top}px`);
  root.style.setProperty('--safe-area-right', `${insets.right}px`);
  root.style.setProperty('--safe-area-bottom', `${insets.bottom}px`);
  root.style.setProperty('--safe-area-left', `${insets.left}px`);
  root.style.setProperty('--keyboard-height', `${insets.ime}px`);
  // A settled insets application ends any native per-frame animation markers;
  // native frame pushes re-add data-keyboard-animating on the next frame.
  root.removeAttribute('data-keyboard-animating');
}

// Shared store so L2SandboxHost forwards settled & per-frame insets without
// scraping getComputedStyle or installing a second MutationObserver.
let currentInsets: SystemInsets = readAndroidBridgeInsets() ?? ZERO_INSETS;
let currentAnimating = false;
const storeListeners = new Set<() => void>();
const frameListeners = new Set<() => void>();
let stopObservers: (() => void) | null = null;

function notifyStore(settledChanged: boolean, frameChanged: boolean): void {
  if (settledChanged) {
    for (const cb of storeListeners) cb();
  }
  if (frameChanged) {
    for (const cb of frameListeners) cb();
  }
}

function publishInsets(next: SystemInsets, animating: boolean, applyDom: boolean): void {
  const insetsChanged = !sameInsets(currentInsets, next);
  const animatingChanged = currentAnimating !== animating;
  if (applyDom) {
    applyCssInsets(next);
  }
  if (!insetsChanged && !animatingChanged) return;
  currentInsets = next;
  currentAnimating = animating;
  notifyStore(insetsChanged && !animating, true);
}

function startObservingViewportInsets(): void {
  if (stopObservers || typeof window === 'undefined') return;
  let nativeDriven = hasAnyAndroidBridge();
  let active = true;
  currentAnimating =
    typeof document !== 'undefined' &&
    document.documentElement.hasAttribute('data-keyboard-animating');

  const bridgeInsets = readAndroidBridgeInsets();
  if (bridgeInsets) {
    nativeDriven = true;
    if (!sameInsets(currentInsets, bridgeInsets)) {
      currentInsets = bridgeInsets;
    }
    applyCssInsets(bridgeInsets);
    currentAnimating = false;
  } else {
    currentInsets = ZERO_INSETS;
  }

  const updateFromVisualViewport = (notify = true) => {
    if (nativeDriven) return;
    const vv = window.visualViewport;
    if (!vv) return;
    const keyboard = Math.max(0, Math.round(window.innerHeight - vv.height - vv.offsetTop));
    document.documentElement.style.setProperty('--keyboard-height', `${keyboard}px`);
    if (currentInsets.ime !== keyboard || currentAnimating) {
      currentInsets = { ...currentInsets, ime: keyboard };
      currentAnimating = false;
      if (notify) {
        notifyStore(true, true);
      }
    }
  };
  const onVisualViewportChange = () => updateFromVisualViewport(true);

  const vv = window.visualViewport;
  if (vv) {
    if (!nativeDriven) {
      updateFromVisualViewport(false);
    }
    vv.addEventListener('resize', onVisualViewportChange);
    vv.addEventListener('scroll', onVisualViewportChange);
  }

  const onNativeInsets = (ev: Event) => {
    const next = normalizeInsets((ev as CustomEvent<Partial<SystemInsets>>).detail);
    if (!next) return;
    nativeDriven = true;
    // A `ride:insets` event always represents a settled native snapshot;
    // applyCssInsets writes the final --keyboard-height and clears data-keyboard-animating.
    publishInsets(next, false, true);
  };
  window.addEventListener('ride:insets', onNativeInsets);

  // Per-frame IME forwarding: native WindowInsetsAnimation updates only the
  // host :root --keyboard-height and data-keyboard-animating attributes until
  // settle. Bridge those updates into the shared store once.
  let observer: MutationObserver | null = null;
  if (typeof MutationObserver !== 'undefined' && typeof document !== 'undefined') {
    const root = document.documentElement;
    observer = new MutationObserver(() => {
      const ime = Number.parseFloat(root.style.getPropertyValue('--keyboard-height')) || 0;
      const animating = root.hasAttribute('data-keyboard-animating');
      if (ime === currentInsets.ime && animating === currentAnimating) return;
      currentInsets = { ...currentInsets, ime };
      currentAnimating = animating;
      notifyStore(!animating, true);
    });
    observer.observe(root, {
      attributes: true,
      attributeFilter: ['style', 'data-keyboard-animating'],
    });
  }

  if (isTauriEnvironment()) {
    void hostApi
      .getSystemInsets()
      .then((nativeInsets) => {
        if (!active) return;
        const normalized = normalizeInsets(nativeInsets);
        if (
          normalized &&
          (normalized.top > 0 ||
            normalized.bottom > 0 ||
            normalized.left > 0 ||
            normalized.right > 0 ||
            normalized.ime > 0)
        ) {
          nativeDriven = true;
          publishInsets(normalized, false, true);
        }
      })
      .catch(() => {});
  }

  stopObservers = () => {
    active = false;
    observer?.disconnect();
    if (vv) {
      vv.removeEventListener('resize', onVisualViewportChange);
      vv.removeEventListener('scroll', onVisualViewportChange);
    }
    window.removeEventListener('ride:insets', onNativeInsets);
    if (typeof document !== 'undefined') {
      document.documentElement.removeAttribute('data-keyboard-animating');
    }
    currentAnimating = false;
    currentInsets = ZERO_INSETS;
  };
}

export function getViewportInsetsSnapshot(): SystemInsets {
  if (!stopObservers) {
    const bridge = readAndroidBridgeInsets();
    if (bridge) {
      if (!sameInsets(currentInsets, bridge)) {
        currentInsets = bridge;
      }
      return currentInsets;
    }
  }
  return currentInsets;
}

export function getKeyboardAnimatingSnapshot(): boolean {
  return currentAnimating;
}

export function subscribeViewportInsets(cb: () => void, includeFrames = false): () => void {
  const wasEmpty = storeListeners.size + frameListeners.size === 0;
  const target = includeFrames ? frameListeners : storeListeners;
  target.add(cb);
  if (wasEmpty) {
    startObservingViewportInsets();
  }
  return () => {
    target.delete(cb);
    if (storeListeners.size + frameListeners.size === 0 && stopObservers) {
      const stop = stopObservers;
      stopObservers = null;
      stop();
    }
  };
}

function subscribeSettledViewportInsets(cb: () => void): () => void {
  return subscribeViewportInsets(cb, false);
}

function getServerInsetsSnapshot(): SystemInsets {
  return ZERO_INSETS;
}

const useIsoLayoutEffect = typeof window !== 'undefined' ? useLayoutEffect : useEffect;

export function useViewportInsets(): SystemInsets {
  const insets = useSyncExternalStore(
    subscribeSettledViewportInsets,
    getViewportInsetsSnapshot,
    getServerInsetsSnapshot,
  );

  useIsoLayoutEffect(() => {
    const bridgeInsets = readAndroidBridgeInsets();
    if (bridgeInsets) {
      applyCssInsets(bridgeInsets);
      if (!sameInsets(currentInsets, bridgeInsets)) {
        currentInsets = bridgeInsets;
      }
    }
  }, []);

  return insets;
}
