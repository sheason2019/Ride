import type { SystemInsets } from './types';

export const ZERO_SYSTEM_INSETS: SystemInsets = { top: 0, right: 0, bottom: 0, left: 0, ime: 0 };

function toNonNegative(value: unknown): number {
  const num = Number(value ?? 0);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

export function normalizeSystemInsets(raw: unknown): SystemInsets {
  if (!raw || typeof raw !== 'object') return { ...ZERO_SYSTEM_INSETS };
  const detail = raw as Partial<SystemInsets>;
  return {
    top: toNonNegative(detail.top),
    right: toNonNegative(detail.right),
    bottom: toNonNegative(detail.bottom),
    left: toNonNegative(detail.left),
    ime: toNonNegative(detail.ime),
  };
}

export function sameSystemInsets(a: SystemInsets, b: SystemInsets): boolean {
  return a.top === b.top && a.right === b.right && a.bottom === b.bottom && a.left === b.left && a.ime === b.ime;
}

/** Write remaining insets onto a root element across every variable layer so
 *  raw, remaining, and keyboard reads all agree. This helper is strictly
 *  opt-in: createSandboxClientSdk() never calls it automatically. */
export function applyRemainingInsets(
  insets: SystemInsets,
  root?: HTMLElement,
  keyboardAnimating?: boolean,
  windowChromeTopPx?: number,
): void {
  const target = root ?? (typeof document !== 'undefined' ? document.documentElement : null);
  if (!target) return;
  const normalized = normalizeSystemInsets(insets);
  target.style.setProperty('--safe-area-top', `${normalized.top}px`);
  target.style.setProperty('--safe-area-right', `${normalized.right}px`);
  target.style.setProperty('--safe-area-bottom', `${normalized.bottom}px`);
  target.style.setProperty('--safe-area-left', `${normalized.left}px`);
  target.style.setProperty('--ride-raw-inset-top', `${normalized.top}px`);
  target.style.setProperty('--ride-raw-inset-right', `${normalized.right}px`);
  target.style.setProperty('--ride-raw-inset-bottom', `${normalized.bottom}px`);
  target.style.setProperty('--ride-raw-inset-left', `${normalized.left}px`);
  target.style.setProperty('--inset-top', `${normalized.top}px`);
  target.style.setProperty('--inset-right', `${normalized.right}px`);
  target.style.setProperty('--inset-bottom', `${normalized.bottom}px`);
  target.style.setProperty('--inset-left', `${normalized.left}px`);
  target.style.setProperty('--keyboard-height', `${normalized.ime}px`);
  if (windowChromeTopPx !== undefined) {
    const windowChromeTop =
      Number.isFinite(windowChromeTopPx) && windowChromeTopPx > 0 ? windowChromeTopPx : 0;
    target.style.setProperty('--ride-window-chrome-top', `${windowChromeTop}px`);
  }
  // Mirror the host's per-frame IME animation marker so CSS can follow
  // native frames 1:1 while animating and only glide on settle jumps.
  // Undefined leaves the marker untouched (theme re-applies, env syncs).
  if (keyboardAnimating === true) {
    target.setAttribute('data-keyboard-animating', 'true');
  } else if (keyboardAnimating === false) {
    target.removeAttribute('data-keyboard-animating');
  }
}
