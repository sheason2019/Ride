import { useEffect, useState } from 'react';
import { hostApi, isTauriEnvironment, type SystemInsets } from '@ride/sdk';

const ZERO_INSETS: SystemInsets = { top: 0, right: 0, bottom: 0, left: 0, ime: 0 };

function applyCssInsets(insets: SystemInsets) {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  root.style.setProperty('--inset-top', `${insets.top}px`);
  root.style.setProperty('--inset-right', `${insets.right}px`);
  root.style.setProperty('--inset-bottom', `${insets.bottom}px`);
  root.style.setProperty('--inset-left', `${insets.left}px`);
  root.style.setProperty('--safe-area-top', `${insets.top}px`);
  root.style.setProperty('--safe-area-right', `${insets.right}px`);
  root.style.setProperty('--safe-area-bottom', `${insets.bottom}px`);
  root.style.setProperty('--safe-area-left', `${insets.left}px`);
  root.style.setProperty('--keyboard-height', `${insets.ime}px`);
}

export function useViewportInsets(): SystemInsets {
  const [insets, setInsets] = useState<SystemInsets>(ZERO_INSETS);

  useEffect(() => {
    if (typeof window === 'undefined') return;

    const updateFromVisualViewport = () => {
      const vv = window.visualViewport;
      if (!vv) return;
      const keyboard = Math.max(0, Math.round(window.innerHeight - vv.height - vv.offsetTop));
      document.documentElement.style.setProperty('--keyboard-height', `${keyboard}px`);
      setInsets((prev) => (prev.ime === keyboard ? prev : { ...prev, ime: keyboard }));
    };

    const vv = window.visualViewport;
    if (vv) {
      updateFromVisualViewport();
      vv.addEventListener('resize', updateFromVisualViewport);
      vv.addEventListener('scroll', updateFromVisualViewport);
    }

    const onNativeInsets = (ev: Event) => {
      const detail = (ev as CustomEvent<Partial<SystemInsets>>).detail;
      if (!detail) return;
      const next: SystemInsets = {
        top: Number(detail.top ?? 0),
        right: Number(detail.right ?? 0),
        bottom: Number(detail.bottom ?? 0),
        left: Number(detail.left ?? 0),
        ime: Number(detail.ime ?? 0),
      };
      applyCssInsets(next);
      setInsets(next);
    };
    window.addEventListener('ride:insets', onNativeInsets);

    if (isTauriEnvironment()) {
      void hostApi
        .getSystemInsets()
        .then((nativeInsets) => {
          if (
            nativeInsets.top > 0 ||
            nativeInsets.bottom > 0 ||
            nativeInsets.left > 0 ||
            nativeInsets.right > 0 ||
            nativeInsets.ime > 0
          ) {
            applyCssInsets(nativeInsets);
            setInsets(nativeInsets);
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
    };
  }, []);

  return insets;
}
