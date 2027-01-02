(() => {
  'use strict';

  if (typeof window === 'undefined' || window.__RIDE_SUBFRAME_ROUTER__) {
    return;
  }
  if (window.parent === window || window.top !== window.parent) {
    return;
  }

  const loc = window.location;
  if (loc.protocol !== 'http:' && loc.protocol !== 'https:') {
    return;
  }
  const hostname = (loc.hostname || '').toLowerCase();
  if (
    !hostname ||
    hostname === 'tauri.localhost' ||
    hostname === 'asset.localhost' ||
    hostname === 'ipc.localhost' ||
    hostname.endsWith('.tauri.localhost')
  ) {
    return;
  }

  const hist = window.history;
  const origReplaceState = hist.replaceState.bind(hist);
  const origState = hist.state ?? null;

  const normalizeSubPath = (raw) => {
    const stripped = String(raw ?? '').trim().replace(/^#/, '').trim();
    if (!stripped || stripped === '/') return '/';
    const qIdx = stripped.indexOf('?');
    const pathRaw = qIdx < 0 ? stripped : stripped.slice(0, qIdx);
    const queryRaw = qIdx < 0 ? '' : stripped.slice(qIdx);
    const cleanPath =
      !pathRaw || pathRaw === '/' ? '/' : pathRaw.startsWith('/') ? pathRaw : `/${pathRaw}`;
    const cleanQuery = queryRaw === '?' ? '' : queryRaw;
    return `${cleanPath}${cleanQuery}`;
  };

  const encodeHashSubPath = (hashSub) => {
    const clean = normalizeSubPath(hashSub);
    return clean === '/' ? '/' : `/?__ride_hash=${encodeURIComponent(clean)}`;
  };

  const decodeHostSubPath = (raw) => {
    const normalized = normalizeSubPath(raw);
    const qIdx = normalized.indexOf('?');
    const pathPart = qIdx < 0 ? normalized : normalized.slice(0, qIdx);
    const queryPart = qIdx < 0 ? '' : normalized.slice(qIdx + 1);
    if (pathPart === '/' && queryPart) {
      const params = new URLSearchParams(queryPart);
      if (params.has('__ride_hash')) {
        const hashRaw = params.get('__ride_hash') || '/';
        const cleanHash = normalizeSubPath(hashRaw);
        params.delete('__ride_hash');
        params.delete('v');
        if ([...params.keys()].length === 0) {
          return {
            subPath: encodeHashSubPath(cleanHash),
            guestUrl: cleanHash === '/' ? '/' : `/#${cleanHash}`,
          };
        }
      }
    }
    return { subPath: normalized, guestUrl: normalized };
  };

  const parseInitialLocation = () => {
    const params = new URLSearchParams(loc.search || '');
    params.delete('v');
    const hasRideHash = params.has('__ride_hash');
    const rideHashRaw = hasRideHash ? params.get('__ride_hash') || '/' : '';
    params.delete('__ride_hash');
    const cleanQs = params.toString();
    const cleanSearch = cleanQs ? `?${cleanQs}` : '';
    const pathname = loc.pathname || '/';

    if (hasRideHash) {
      const cleanHash = normalizeSubPath(rideHashRaw);
      return {
        subPath: encodeHashSubPath(cleanHash),
        guestUrl: cleanHash === '/' ? '/' : `/#${cleanHash}`,
      };
    }
    if (pathname === '/' && !cleanSearch && loc.hash && loc.hash.startsWith('#/')) {
      const cleanHash = normalizeSubPath(loc.hash);
      return {
        subPath: encodeHashSubPath(cleanHash),
        guestUrl: `/#${cleanHash}`,
      };
    }
    const subPath = normalizeSubPath(`${pathname}${cleanSearch}`);
    return {
      subPath,
      guestUrl: `${subPath}${loc.hash || ''}`,
    };
  };

  const parseGuestUrl = (url) => {
    const resolved = new URL(String(url ?? loc.href), loc.href);
    if (resolved.origin !== loc.origin) {
      throw new DOMException('Blocked cross-origin history state URL', 'SecurityError');
    }
    if (resolved.pathname === '/' && !resolved.search && resolved.hash && resolved.hash.startsWith('#/')) {
      const cleanHash = normalizeSubPath(resolved.hash);
      return {
        subPath: encodeHashSubPath(cleanHash),
        guestUrl: `/#${cleanHash}`,
      };
    }
    const subPath = normalizeSubPath(`${resolved.pathname || '/'}${resolved.search || ''}`);
    return {
      subPath,
      guestUrl: `${subPath}${resolved.hash || ''}`,
    };
  };

  const initial = parseInitialLocation();
  const initialActual = `${loc.pathname || '/'}${loc.search || ''}${loc.hash || ''}`;
  if (initial.guestUrl !== initialActual) {
    origReplaceState(origState, '', initial.guestUrl);
  }

  const entries = [{ subPath: initial.subPath, guestUrl: initial.guestUrl, state: origState }];
  let index = 0;
  let userNavigated = false;
  let suppressNativeHash = false;
  let hostOrigin = null;
  let pendingPost = null;
  const queuedRpcs = [];
  let negativeRpcSeq = -1;
  const listeners = new Set();

  const isTargetableOrigin = (origin) =>
    Boolean(
      origin &&
        origin !== 'null' &&
        (origin.startsWith('http://') ||
          origin.startsWith('https://') ||
          origin.startsWith('tauri://')),
    );

  const notifyListeners = () => {
    const cur = entries[index].subPath;
    for (const cb of [...listeners]) {
      cb(cur);
    }
  };

  const postToHost = (msg) => {
    if (hostOrigin && isTargetableOrigin(hostOrigin)) {
      window.parent.postMessage(msg, hostOrigin);
      return true;
    }
    if (msg.type === 'ride:subpath') {
      pendingPost = msg;
    } else if (msg.type === 'ride:rpc') {
      queuedRpcs.push(msg);
    }
    return false;
  };

  const dispatchRouteEvents = (state, oldHref, oldHash) => {
    const newHref = loc.href;
    const newHash = loc.hash;
    if (typeof window.PopStateEvent === 'function') {
      window.dispatchEvent(new window.PopStateEvent('popstate', { state }));
    }
    if (oldHash !== newHash && typeof window.HashChangeEvent === 'function') {
      window.dispatchEvent(
        new window.HashChangeEvent('hashchange', { oldURL: oldHref, newURL: newHref }),
      );
    }
  };

  const applyGuestState = (state, unused, guestUrl, emitHashChange) => {
    const oldHref = loc.href;
    const oldHash = loc.hash;
    suppressNativeHash = true;
    try {
      origReplaceState(state, unused, guestUrl);
      if (emitHashChange && oldHash !== loc.hash && typeof window.HashChangeEvent === 'function') {
        window.dispatchEvent(
          new window.HashChangeEvent('hashchange', { oldURL: oldHref, newURL: loc.href }),
        );
      }
    } finally {
      suppressNativeHash = false;
    }
  };

  const stepToIndex = (nextIdx, postReplace) => {
    const oldHref = loc.href;
    const oldHash = loc.hash;
    index = nextIdx;
    const entry = entries[index];
    suppressNativeHash = true;
    try {
      origReplaceState(entry.state, '', entry.guestUrl);
      dispatchRouteEvents(entry.state, oldHref, oldHash);
    } finally {
      suppressNativeHash = false;
    }
    notifyListeners();
    if (postReplace) {
      postToHost({
        type: 'ride:subpath',
        subPath: entry.subPath,
        replace: true,
        routerCanBack: index > 0,
      });
    }
  };

  const commitState = (mode, state, unused, url) => {
    userNavigated = true;
    const target = parseGuestUrl(url);
    const nextState = state ?? null;
    applyGuestState(nextState, unused ?? '', target.guestUrl, false);
    if (mode === 'push') {
      entries.splice(index + 1);
      entries.push({ subPath: target.subPath, guestUrl: target.guestUrl, state: nextState });
      index = entries.length - 1;
    } else {
      entries[index] = { subPath: target.subPath, guestUrl: target.guestUrl, state: nextState };
    }
    notifyListeners();
    postToHost({
      type: 'ride:subpath',
      subPath: target.subPath,
      replace: mode === 'replace',
      routerCanBack: index > 0,
    });
  };

  const virtualPushState = (state, unused, url) => commitState('push', state, unused, url);
  const virtualReplaceState = (state, unused, url) => commitState('replace', state, unused, url);

  const virtualGo = (delta) => {
    const d = Math.trunc(Number(delta ?? 0));
    if (!d) return;
    queueMicrotask(() => {
      const targetIdx = index + d;
      if (targetIdx >= 0 && targetIdx < entries.length) {
        stepToIndex(targetIdx, true);
      } else if (d < 0 && index > 0) {
        stepToIndex(0, true);
      } else if (d < 0 && index === 0) {
        postToHost({ type: 'ride:rpc', id: negativeRpcSeq--, kind: 'navigation:goBack' });
      }
    });
  };

  hist.pushState = virtualPushState;
  hist.replaceState = virtualReplaceState;
  hist.go = virtualGo;
  hist.back = () => virtualGo(-1);
  hist.forward = () => virtualGo(1);

  Object.defineProperty(hist, 'length', {
    configurable: true,
    get: () => entries.length,
  });
  Object.defineProperty(hist, 'state', {
    configurable: true,
    get: () => entries[index]?.state ?? null,
  });

  window.addEventListener('click', (event) => {
    if (
      event.defaultPrevented ||
      event.button !== 0 ||
      event.metaKey ||
      event.ctrlKey ||
      event.shiftKey ||
      event.altKey
    ) {
      return;
    }
    const target = event.target;
    const anchor = target && typeof target.closest === 'function' ? target.closest('a[href]') : null;
    if (!anchor || anchor.hasAttribute('download')) {
      return;
    }
    const anchorTarget = (anchor.getAttribute('target') || '').trim().toLowerCase();
    if (anchorTarget && anchorTarget !== '_self') {
      return;
    }
    const rawHref = anchor.getAttribute('href');
    if (!rawHref) return;
    let resolved;
    try {
      resolved = new URL(rawHref, loc.href);
    } catch {
      return;
    }
    if (resolved.origin !== loc.origin) {
      return;
    }
    if (
      resolved.pathname === loc.pathname &&
      resolved.search === loc.search &&
      resolved.hash
    ) {
      event.preventDefault();
      if (resolved.hash.startsWith('#/')) {
        const oldHref = loc.href;
        const oldHash = loc.hash;
        virtualPushState(null, '', resolved.hash);
        suppressNativeHash = true;
        try {
          dispatchRouteEvents(null, oldHref, oldHash);
        } finally {
          suppressNativeHash = false;
        }
      } else {
        const nextUrl = `${loc.pathname || '/'}${loc.search || ''}${resolved.hash}`;
        applyGuestState(entries[index]?.state ?? null, '', nextUrl, false);
        try {
          const id = decodeURIComponent(resolved.hash.slice(1));
          const el = id ? document.getElementById(id) : null;
          el?.scrollIntoView?.();
        } catch {
          // ignore malformed fragment encoding
        }
      }
      return;
    }
    event.preventDefault();
    loc.replace(resolved.href);
  });

  window.addEventListener('hashchange', () => {
    if (suppressNativeHash || !loc.hash || !loc.hash.startsWith('#/')) {
      return;
    }
    const cleanHash = normalizeSubPath(loc.hash);
    const subPath = encodeHashSubPath(cleanHash);
    if (subPath === entries[index].subPath) {
      return;
    }
    userNavigated = true;
    const guestUrl = `/#${cleanHash}`;
    entries.splice(index + 1);
    entries.push({ subPath, guestUrl, state: null });
    index = entries.length - 1;
    notifyListeners();
    postToHost({
      type: 'ride:subpath',
      subPath,
      replace: false,
      routerCanBack: index > 0,
    });
  });

  window.addEventListener('message', (event) => {
    if (event.source !== window.parent) return;
    const data = event.data;
    if (!data || typeof data !== 'object' || typeof data.type !== 'string') return;
    if (hostOrigin && event.origin !== hostOrigin) return;

    if (data.type === 'ride:env') {
      if (isTargetableOrigin(event.origin)) {
        hostOrigin = event.origin;
        if (queuedRpcs.length > 0) {
          const batch = queuedRpcs.splice(0, queuedRpcs.length);
          for (const item of batch) {
            window.parent.postMessage(item, hostOrigin);
          }
        }
        if (pendingPost) {
          const msg = pendingPost;
          pendingPost = null;
          window.parent.postMessage(msg, hostOrigin);
        }
      }
      if (!userNavigated && typeof data.subPath === 'string') {
        const target = decodeHostSubPath(data.subPath);
        if (target.subPath !== entries[0].subPath) {
          const oldHref = loc.href;
          const oldHash = loc.hash;
          entries[0] = { subPath: target.subPath, guestUrl: target.guestUrl, state: entries[0].state };
          suppressNativeHash = true;
          try {
            origReplaceState(entries[0].state, '', target.guestUrl);
            dispatchRouteEvents(entries[0].state, oldHref, oldHash);
          } finally {
            suppressNativeHash = false;
          }
          notifyListeners();
        }
      }
      return;
    }

    if (data.type === 'ride:subpath-sync' && typeof data.subPath === 'string') {
      const target = decodeHostSubPath(data.subPath);
      if (target.subPath !== entries[index].subPath) {
        userNavigated = true;
        if (!data.replace && index > 0 && entries[index - 1].subPath === target.subPath) {
          stepToIndex(index - 1, false);
        } else if (
          !data.replace &&
          index + 1 < entries.length &&
          entries[index + 1].subPath === target.subPath
        ) {
          stepToIndex(index + 1, false);
        } else {
          const oldHref = loc.href;
          const oldHash = loc.hash;
          let nextState = null;
          if (data.replace) {
            nextState = entries[index].state;
            entries[index] = { subPath: target.subPath, guestUrl: target.guestUrl, state: nextState };
          } else {
            entries.splice(index + 1);
            entries.push({ subPath: target.subPath, guestUrl: target.guestUrl, state: null });
            index = entries.length - 1;
          }
          suppressNativeHash = true;
          try {
            origReplaceState(nextState, '', target.guestUrl);
            dispatchRouteEvents(nextState, oldHref, oldHash);
          } finally {
            suppressNativeHash = false;
          }
          notifyListeners();
        }
      }
      if (hostOrigin) {
        postToHost({ type: 'ride:router-back-state', routerCanBack: index > 0 });
      } else {
        postToHost({
          type: 'ride:router-ready',
          routerCanBack: index > 0,
          subPath: entries[index].subPath,
        });
      }
      return;
    }

    if (data.type === 'ride:router-back') {
      const reqIdProp = typeof data.reqId === 'number' ? { reqId: data.reqId } : {};
      if (index > 0) {
        stepToIndex(index - 1, true);
        postToHost({
          type: 'ride:back-ack',
          ...reqIdProp,
          source: 'router',
          consumed: true,
          routerCanBack: index > 0,
        });
      } else {
        postToHost({
          type: 'ride:back-ack',
          ...reqIdProp,
          source: 'router',
          consumed: false,
          routerCanBack: false,
        });
      }
    }
  });

  window.__RIDE_SUBFRAME_ROUTER__ = {
    getSubPath: () => entries[index].subPath,
    canGoBack: () => index > 0,
    navigate: (sub, opts) => {
      const target = decodeHostSubPath(sub);
      if (target.subPath === entries[index].subPath) return;
      if (opts && opts.replace) {
        virtualReplaceState(null, '', target.guestUrl);
      } else {
        virtualPushState(null, '', target.guestUrl);
      }
    },
    goBack: () => {
      if (index <= 0) return false;
      stepToIndex(index - 1, true);
      return true;
    },
    subscribe: (cb) => {
      listeners.add(cb);
      return () => {
        listeners.delete(cb);
      };
    },
  };

  const announceReady = () => {
    window.parent.postMessage(
      {
        type: 'ride:router-ready',
        routerCanBack: index > 0,
        subPath: entries[index].subPath,
      },
      '*',
    );
  };
  announceReady();
  if (typeof document !== 'undefined' && document.readyState === 'loading') {
    document.addEventListener(
      'DOMContentLoaded',
      () => {
        if (hostOrigin === null) {
          announceReady();
        }
      },
      { once: true },
    );
  }
})();
