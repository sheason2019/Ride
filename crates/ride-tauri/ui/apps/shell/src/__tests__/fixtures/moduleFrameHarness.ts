import { fireEvent } from '@testing-library/react';
import { connectHostBridge, type RideModuleSdk } from '@ride/sdk';

/**
 * Installs a mock `window.parent` distinct from `window` so jsdom tests exercise
 * the real embedded `window.parent !== window` and `event.source === window.parent`
 * checks inside `connectHostBridge()`.
 */
export function installMockParentWindow(
  onGuestPost: (data: unknown, targetOrigin?: string) => void,
): { parentWindow: Window; restore: () => void } {
  const originalParentDescriptor = Object.getOwnPropertyDescriptor(window, 'parent');
  const parentWindow = {
    postMessage: (data: unknown, targetOrigin?: string) => {
      onGuestPost(data, targetOrigin);
    },
  } as unknown as Window;
  Object.defineProperty(window, 'parent', {
    configurable: true,
    value: parentWindow,
  });
  let restored = false;
  return {
    parentWindow,
    restore: () => {
      if (restored) return;
      restored = true;
      if (originalParentDescriptor) {
        Object.defineProperty(window, 'parent', originalParentDescriptor);
      } else {
        Object.defineProperty(window, 'parent', { configurable: true, value: window });
      }
    },
  };
}

/**
 * Wires an HTMLIFrameElement rendered by <ModuleFrame> to an in-process
 * connectHostBridge() instance over jsdom MessageEvents with distinct
 * `window.parent` and exact origins.
 */
export function attachModuleFrameGuest(
  iframe: HTMLIFrameElement,
  opts?: { hostOrigin?: string; onHostPost?: (data: unknown, targetOrigin: string) => void },
): {
  sdk: RideModuleSdk;
  hostOrigin: string;
  moduleOrigin: string;
  parentWindow: Window;
  contentWindow: Window;
} {
  const hostOrigin = opts?.hostOrigin ?? 'http://tauri.localhost';
  const moduleOrigin = new URL(iframe.getAttribute('src') || 'http://module.localhost:17433').origin;

  let parentWindow!: Window;
  const fakeContentWindow = {
    postMessage: (data: unknown, targetOrigin: string) => {
      opts?.onHostPost?.(data, targetOrigin);
      window.dispatchEvent(
        new MessageEvent('message', {
          data,
          origin: hostOrigin,
          source: parentWindow,
        }),
      );
    },
  } as unknown as Window;

  Object.defineProperty(iframe, 'contentWindow', {
    configurable: true,
    value: fakeContentWindow,
  });

  const parentMock = installMockParentWindow((guestMsg) => {
    window.dispatchEvent(
      new MessageEvent('message', {
        data: guestMsg,
        origin: moduleOrigin,
        source: fakeContentWindow,
      }),
    );
  });
  parentWindow = parentMock.parentWindow;

  const rawSdk = connectHostBridge();
  fireEvent.load(iframe);

  const sdk: RideModuleSdk = {
    ...rawSdk,
    dispose: () => {
      rawSdk.dispose?.();
      parentMock.restore();
    },
  };

  return { sdk, hostOrigin, moduleOrigin, parentWindow, contentWindow: fakeContentWindow };
}
