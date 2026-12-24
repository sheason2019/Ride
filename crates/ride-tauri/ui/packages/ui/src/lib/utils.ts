import { clsx, type ClassValue } from 'clsx';
import { twMerge } from 'tailwind-merge';

export function cn(...inputs: ClassValue[]): string {
  return twMerge(clsx(inputs));
}

/**
 * Swallows the single synthetic `click` that follows an outside `pointerdown`
 * dismissal on touch/WebView devices so closing a Dialog or Popover by tapping
 * outside never triggers underlying buttons or list rows.
 */
export function swallowNextOutsideClick(triggerEvent?: Event): void {
  if (typeof window === 'undefined') return;
  if (
    triggerEvent &&
    triggerEvent.type !== 'pointerdown' &&
    triggerEvent.type !== 'mousedown' &&
    triggerEvent.type !== 'touchstart'
  ) {
    return;
  }
  let releaseTimer: number | undefined;
  const onClick = (event: MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
    cleanup();
  };
  const onRelease = () => {
    // Browser dispatches synthetic `click` immediately after pointerup/mouseup;
    // release on the next macrotask so dragged gestures never leave a dangling guard.
    if (releaseTimer === undefined) {
      releaseTimer = window.setTimeout(cleanup, 0);
    }
  };
  const cleanup = () => {
    window.removeEventListener('click', onClick, true);
    window.removeEventListener('pointerup', onRelease, true);
    window.removeEventListener('mouseup', onRelease, true);
    window.removeEventListener('pointercancel', cleanup, true);
    window.clearTimeout(fallbackTimer);
    if (releaseTimer !== undefined) window.clearTimeout(releaseTimer);
  };
  window.addEventListener('click', onClick, true);
  window.addEventListener('pointerup', onRelease, true);
  window.addEventListener('mouseup', onRelease, true);
  window.addEventListener('pointercancel', cleanup, true);
  const fallbackTimer = window.setTimeout(cleanup, 400);
}
