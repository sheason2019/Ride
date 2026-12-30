import { useCallback, useRef, type KeyboardEvent as ReactKeyboardEvent } from 'react';

const COMPOSITION_END_GUARD_MS = 50;

/**
 * Detects whether a keyboard event belongs to an active or committing IME
 * composition. Checks `isComposing`, `key === 'Process'`, and `keyCode === 229`
 * (macOS WKWebView / Safari fires `compositionend` before the committing
 * `Enter` `keydown`, leaving `isComposing === false` with `keyCode === 229`).
 */
export function isImeComposingEvent(e: ReactKeyboardEvent | KeyboardEvent): boolean {
  const native = 'nativeEvent' in e ? e.nativeEvent : e;
  return Boolean(native.isComposing || native.key === 'Process' || native.keyCode === 229);
}

/**
 * Tracks IME composition lifecycle for text inputs / textareas to guard against
 * both WebKit (`compositionend` -> `keydown` with `keyCode === 229`) and
 * third-party macOS IMEs that emit a trailing `Enter` `keydown` immediately
 * after `compositionend`.
 */
export function useImeComposition() {
  const composingRef = useRef(false);
  const lastCompositionEndRef = useRef(0);

  const onCompositionStart = useCallback(() => {
    composingRef.current = true;
  }, []);

  const onCompositionEnd = useCallback(() => {
    composingRef.current = false;
    lastCompositionEndRef.current = Date.now();
  }, []);

  const isComposingKeyDown = useCallback((e: ReactKeyboardEvent) => {
    if (composingRef.current || isImeComposingEvent(e)) {
      return true;
    }
    if (
      e.key === 'Enter' &&
      lastCompositionEndRef.current > 0 &&
      Date.now() - lastCompositionEndRef.current < COMPOSITION_END_GUARD_MS
    ) {
      lastCompositionEndRef.current = 0;
      return true;
    }
    return false;
  }, []);

  return {
    compositionProps: {
      onCompositionStart,
      onCompositionEnd,
    },
    isComposingKeyDown,
  };
}
