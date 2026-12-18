/**
 * Normalize a guest sub-path (path + optional `?query`) to a leading-slash form.
 */
export function normalizeGuestSubPath(raw: string): string {
  let trimmed = raw.trim();
  if (trimmed.startsWith('#')) {
    trimmed = trimmed.slice(1).trim();
  }
  if (!trimmed || trimmed === '/') {
    return '/';
  }
  const qIdx = trimmed.indexOf('?');
  const pathPart = qIdx < 0 ? trimmed : trimmed.slice(0, qIdx);
  const queryPart = qIdx < 0 ? '' : trimmed.slice(qIdx);
  const cleanPath =
    !pathPart || pathPart === '/'
      ? '/'
      : pathPart.startsWith('/')
        ? pathPart
        : `/${pathPart}`;
  return `${cleanPath}${queryPart === '?' ? '' : queryPart}`;
}

/**
 * Passively listen for child-iframe `hashchange` navigations and report them back to
 * the Host without ever writing to `window.location` (custom schemes such as `ride-mod://`
 * inside `sandbox="allow-scripts"` opaque-origin frames reject or reload on `location.replace`).
 */
export function bindChildFrameHashSync(opts: {
  getSubPath: () => string;
  onFrameHashChange: (nextSubPath: string) => void;
}): { dispose: () => void } {
  const isChildFrame = typeof window !== 'undefined' && window.parent !== window;
  if (!isChildFrame) {
    return {
      dispose: () => {},
    };
  }

  const onHashChange = () => {
    try {
      const next = normalizeGuestSubPath(window.location.hash || '/');
      if (next !== opts.getSubPath()) {
        opts.onFrameHashChange(next);
      }
    } catch {
      // opaque-origin sandboxed frames may restrict location access
    }
  };

  window.addEventListener('hashchange', onHashChange);

  return {
    dispose: () => {
      window.removeEventListener('hashchange', onHashChange);
    },
  };
}

/**
 * Shared sub-path state + subscription controller used by both sandbox and direct host SDKs.
 */
export function createSubPathController(opts: {
  initialSubPath?: string;
  onEmit: (subPath: string, pushOpts?: { replace?: boolean }) => void;
  bindChildFrame?: boolean;
}) {
  let subPath = normalizeGuestSubPath(opts.initialSubPath ?? '/');
  const listeners = new Set<(next: string) => void>();
  const notify = () => {
    for (const cb of listeners) cb(subPath);
  };
  const hashSync = opts.bindChildFrame
    ? bindChildFrameHashSync({
        getSubPath: () => subPath,
        onFrameHashChange: (next) => {
          subPath = next;
          notify();
          opts.onEmit(next, { replace: true });
        },
      })
    : null;

  return {
    getSubPath: () => subPath,
    pushSubPath: (nextRaw: string, pushOpts?: { replace?: boolean }) => {
      const next = normalizeGuestSubPath(nextRaw);
      if (next === subPath && !pushOpts?.replace) return;
      subPath = next;
      notify();
      opts.onEmit(next, pushOpts);
    },
    applyHostSubPath: (nextRaw: string) => {
      const next = normalizeGuestSubPath(nextRaw);
      if (next === subPath) return;
      subPath = next;
      notify();
    },
    subscribeSubPath: (cb: (next: string) => void) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
    dispose: () => {
      hashSync?.dispose();
      listeners.clear();
    },
  };
}
