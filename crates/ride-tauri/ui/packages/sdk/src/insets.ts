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

/**
 * Reduce the host's raw window insets to the part still unconsumed at the
 * given box: whatever already sits between the window edge and the box
 * (chrome, shell padding) has been avoided by someone else, so only the
 * remainder belongs to the box's own SafeArea. IME passes through whole —
 * avoiding the keyboard is the module's explicit bottomInset choice.
 */
export function computeRemainingInsets(
  raw: SystemInsets,
  rect: { top: number; left: number; right: number; bottom: number },
  viewportWidth: number,
  viewportHeight: number,
): SystemInsets {
  // A box still sliding in can sit partly or wholly outside the viewport,
  // which makes an edge distance negative. Clamp the distance at zero and
  // the result at the raw edge so the remainder stays within [0, rawInset]
  // until the settled geometry is re-measured after the animation.
  const remaining = (rawEdge: number, distance: number): number =>
    Math.min(rawEdge, Math.max(0, rawEdge - Math.max(0, distance)));
  return {
    top: remaining(raw.top, rect.top),
    right: remaining(raw.right, viewportWidth - rect.right),
    bottom: remaining(raw.bottom, viewportHeight - rect.bottom),
    left: remaining(raw.left, rect.left),
    ime: raw.ime,
  };
}

/** Write remaining insets onto a root element (guest :root) across every
 *  variable layer so raw, remaining, and keyboard reads all agree. When
 *  `chromeTopPx` is given, also writes --ride-chrome-top: the host's
 *  floating FAB-row height the guest pads its first row by (system insets
 *  themselves stay in SystemInsets; host chrome is separate). When
 *  `keyboardAnimating` is given, mirrors the host's data-keyboard-animating
 *  marker so dock transitions can disable themselves during native frames. */
export function applyRemainingInsets(
  insets: SystemInsets,
  root?: HTMLElement,
  chromeTopPx?: number,
  keyboardAnimating?: boolean,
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
  if (chromeTopPx !== undefined) {
    const chromeTop = Number.isFinite(chromeTopPx) && chromeTopPx > 0 ? chromeTopPx : 0;
    target.style.setProperty('--ride-chrome-top', `${chromeTop}px`);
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
