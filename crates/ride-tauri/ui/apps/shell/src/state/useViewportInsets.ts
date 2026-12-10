import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { hostApi, isTauriEnvironment, type SystemInsets } from '@ride/sdk';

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
  if (insets.ime > 0) {
    root.setAttribute('data-keyboard-open', 'true');
  } else {
    root.removeAttribute('data-keyboard-open');
  }
}

const useIsoLayoutEffect = typeof window !== 'undefined' ? useLayoutEffect : useEffect;

export function useViewportInsets(): SystemInsets {
  const [insets, setInsets] = useState<SystemInsets>(
    () => readAndroidBridgeInsets() ?? ZERO_INSETS,
  );
  const nativeDrivenRef = useRef<boolean>(hasAnyAndroidBridge());

  useIsoLayoutEffect(() => {
    const bridgeInsets = readAndroidBridgeInsets();
    if (bridgeInsets) {
      nativeDrivenRef.current = true;
      applyCssInsets(bridgeInsets);
      setInsets((prev) => (sameInsets(prev, bridgeInsets) ? prev : bridgeInsets));
    } else if (hasAnyAndroidBridge()) {
      nativeDrivenRef.current = true;
    }
  }, []);

  useEffect(() => {
    if (typeof window === 'undefined') return;

    const bridgeInsets = readAndroidBridgeInsets();
    if (bridgeInsets) {
      nativeDrivenRef.current = true;
      applyCssInsets(bridgeInsets);
      setInsets((prev) => (sameInsets(prev, bridgeInsets) ? prev : bridgeInsets));
    } else if (hasAnyAndroidBridge()) {
      nativeDrivenRef.current = true;
    }

    const updateFromVisualViewport = () => {
      if (nativeDrivenRef.current) return;
      const vv = window.visualViewport;
      if (!vv) return;
      const keyboard = Math.max(0, Math.round(window.innerHeight - vv.height - vv.offsetTop));
      const root = document.documentElement;
      root.style.setProperty('--keyboard-height', `${keyboard}px`);
      if (keyboard > 0) {
        root.setAttribute('data-keyboard-open', 'true');
      } else {
        root.removeAttribute('data-keyboard-open');
      }
      setInsets((prev) => (prev.ime === keyboard ? prev : { ...prev, ime: keyboard }));
    };

    const vv = window.visualViewport;
    if (vv) {
      if (!nativeDrivenRef.current) {
        updateFromVisualViewport();
      }
      vv.addEventListener('resize', updateFromVisualViewport);
      vv.addEventListener('scroll', updateFromVisualViewport);
    }

    const onNativeInsets = (ev: Event) => {
      const next = normalizeInsets((ev as CustomEvent<Partial<SystemInsets>>).detail);
      if (!next) return;
      nativeDrivenRef.current = true;
      applyCssInsets(next);
      setInsets((prev) => (sameInsets(prev, next) ? prev : next));
    };
    window.addEventListener('ride:insets', onNativeInsets);

    if (isTauriEnvironment()) {
      void hostApi
        .getSystemInsets()
        .then((nativeInsets) => {
          const normalized = normalizeInsets(nativeInsets);
          if (
            normalized &&
            (normalized.top > 0 ||
              normalized.bottom > 0 ||
              normalized.left > 0 ||
              normalized.right > 0 ||
              normalized.ime > 0)
          ) {
            nativeDrivenRef.current = true;
            applyCssInsets(normalized);
            setInsets((prev) => (sameInsets(prev, normalized) ? prev : normalized));
          }
        })
        .catch(() => {});
    }

    return () => {
      if (vv) {
        vv.removeEventListener('resize', updateFromVisualViewport);
        vv.removeEventListener('scroll', updateFromVisualViewport);
      }
      window.removeEventListener('ride:insets', onNativeInsets);
      if (typeof document !== 'undefined') {
        document.documentElement.removeAttribute('data-keyboard-open');
        document.documentElement.removeAttribute('data-keyboard-animating');
      }
    };
  }, []);

  return insets;
}
