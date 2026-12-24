import { useEffect, useRef } from 'react';

/**
 * Unified Android system-back stack.
 *
 * Handlers register when their surface becomes active (a dialog opens, a
 * route becomes the central detail page, ...) and unregister when it closes.
 * `handleRideBack` walks the stack top-down: the first handler that returns
 * `true` consumes the press; `false` falls through to the layer below. The
 * shell's route handler sits at the bottom and returns `false` only at the
 * central list root, where the native side backgrounds the app.
 */
export type RideBackHandler = () => boolean;

const backStack: RideBackHandler[] = [];

export function registerBackHandler(handler: RideBackHandler): () => void {
  backStack.push(handler);
  return () => {
    const index = backStack.lastIndexOf(handler);
    if (index >= 0) {
      backStack.splice(index, 1);
    }
  };
}

export function handleRideBack(): boolean {
  // Snapshot: a consuming handler unregisters itself on the next render, and
  // a handler may synchronously toggle state that unregisters neighbors.
  const handlers = [...backStack];
  for (let i = handlers.length - 1; i >= 0; i--) {
    if (handlers[i]()) {
      return true;
    }
  }
  return false;
}

export function installRideBackHandler(): () => void {
  const win = window as unknown as { __rideHandleBack?: () => boolean };
  win.__rideHandleBack = handleRideBack;
  return () => {
    if (win.__rideHandleBack === handleRideBack) {
      delete win.__rideHandleBack;
    }
  };
}

export function useBackHandler(handler: RideBackHandler, active = true): void {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  useEffect(() => {
    if (!active) {
      return;
    }
    return registerBackHandler(() => handlerRef.current());
  }, [active]);
}
