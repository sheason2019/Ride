const GUARDED_TARGETS = new WeakSet<EventTarget>();

/**
 * Suppresses the WebView's default browser context menu across Tier-1 host
 * and L2 guest documents. Registered in the bubble phase so custom React
 * context menu triggers handle and prevent the event first.
 */
export function installNativeContextMenuGuard(
  target: EventTarget | null | undefined = typeof window !== 'undefined' ? window : undefined,
): () => void {
  if (!target || GUARDED_TARGETS.has(target)) {
    return () => {};
  }
  const onContextMenu = (event: Event) => {
    if (!event.defaultPrevented) {
      event.preventDefault();
    }
  };
  GUARDED_TARGETS.add(target);
  target.addEventListener('contextmenu', onContextMenu);
  return () => {
    target.removeEventListener('contextmenu', onContextMenu);
    GUARDED_TARGETS.delete(target);
  };
}
