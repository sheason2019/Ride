import { useCallback, useEffect, useRef, useState } from 'react';
import type { RideModuleSdk } from '@ride/sdk';

interface FallbackStore {
  stack: string[];
  listeners: Set<(subPath: string) => void>;
}

const fallbackStores = new WeakMap<RideModuleSdk, FallbackStore>();

function getFallbackStore(sdk: RideModuleSdk): FallbackStore {
  let store = fallbackStores.get(sdk);
  if (!store) {
    store = { stack: ['/'], listeners: new Set() };
    fallbackStores.set(sdk, store);
  }
  return store;
}

export function normalizeModuleSubPath(raw: string | undefined): string {
  const trimmed = (raw ?? '').trim().replace(/^#/, '').trim();
  if (!trimmed || trimmed === '/') return '/';
  const qIdx = trimmed.indexOf('?');
  const pathRaw = qIdx < 0 ? trimmed : trimmed.slice(0, qIdx);
  const queryRaw = qIdx < 0 ? '' : trimmed.slice(qIdx);
  const pathPart =
    !pathRaw || pathRaw === '/' ? '/' : pathRaw.startsWith('/') ? pathRaw : `/${pathRaw}`;
  const queryPart = queryRaw === '?' ? '' : queryRaw;
  return `${pathPart}${queryPart}`;
}

export function safeDecodeSegment(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

export function useModuleRoute(
  sdk: RideModuleSdk,
  resolveParentSubPath?: (subPath: string) => string | null,
) {
  const hasNativeSubPath =
    typeof sdk.navigation.getSubPath === 'function' &&
    typeof sdk.navigation.navigateSubPath === 'function' &&
    typeof sdk.navigation.subscribeSubPath === 'function';
  const hasCanGoBackSubPath = typeof sdk.navigation.canGoBackSubPath === 'function';

  const readCurrent = useCallback((): string => {
    if (hasNativeSubPath) {
      return normalizeModuleSubPath(sdk.navigation.getSubPath?.());
    }
    const store = getFallbackStore(sdk);
    return store.stack[store.stack.length - 1] ?? '/';
  }, [sdk, hasNativeSubPath]);

  const canPopNativeOrFallback = useCallback((): boolean => {
    if (hasCanGoBackSubPath) {
      return Boolean(sdk.navigation.canGoBackSubPath?.());
    }
    if (hasNativeSubPath) {
      return false;
    }
    return getFallbackStore(sdk).stack.length > 1;
  }, [sdk, hasCanGoBackSubPath, hasNativeSubPath]);

  const [subPath, setSubPath] = useState<string>(readCurrent);
  const [direction, setDirection] = useState<1 | -1>(1);

  const subPathRef = useRef(subPath);
  subPathRef.current = subPath;
  const lastActionRef = useRef<'push' | 'replace' | 'pop' | null>(null);
  const resolveParentRef = useRef(resolveParentSubPath);
  resolveParentRef.current = resolveParentSubPath;

  useEffect(() => {
    const applyNext = (rawNext: string) => {
      const next = normalizeModuleSubPath(rawNext);
      const prev = subPathRef.current;
      const action = lastActionRef.current;
      lastActionRef.current = null;
      if (next === prev) return;
      if (action === null) {
        setDirection(-1);
      }
      subPathRef.current = next;
      setSubPath(next);
    };

    const current = readCurrent();
    if (current !== subPathRef.current) {
      subPathRef.current = current;
      setSubPath(current);
    }

    if (hasNativeSubPath) {
      return sdk.navigation.subscribeSubPath?.(applyNext);
    }
    const store = getFallbackStore(sdk);
    store.listeners.add(applyNext);
    return () => {
      store.listeners.delete(applyNext);
    };
  }, [sdk, hasNativeSubPath, readCurrent]);

  const pushSubPath = useCallback(
    (target: string) => {
      const next = normalizeModuleSubPath(target);
      if (next === subPathRef.current) return;
      setDirection(1);
      lastActionRef.current = 'push';
      if (hasNativeSubPath) {
        sdk.navigation.navigateSubPath?.(next, { replace: false });
      } else {
        const store = getFallbackStore(sdk);
        store.stack.push(next);
        for (const cb of [...store.listeners]) cb(next);
      }
    },
    [sdk, hasNativeSubPath],
  );

  const replaceSubPath = useCallback(
    (target: string) => {
      const next = normalizeModuleSubPath(target);
      if (next === subPathRef.current) return;
      lastActionRef.current = 'replace';
      if (hasNativeSubPath) {
        sdk.navigation.navigateSubPath?.(next, { replace: true });
      } else {
        const store = getFallbackStore(sdk);
        store.stack[store.stack.length - 1] = next;
        for (const cb of [...store.listeners]) cb(next);
      }
    },
    [sdk, hasNativeSubPath],
  );

  const goBackSubRoute = useCallback(() => {
    const cur = subPathRef.current;
    if (canPopNativeOrFallback()) {
      setDirection(-1);
      lastActionRef.current = 'pop';
      if (hasNativeSubPath) {
        void sdk.navigation.goBack();
      } else {
        const store = getFallbackStore(sdk);
        if (store.stack.length > 1) store.stack.pop();
        const next = store.stack[store.stack.length - 1] ?? '/';
        for (const cb of [...store.listeners]) cb(next);
      }
      return;
    }
    const parent = resolveParentRef.current?.(cur) ?? null;
    if (parent !== null) {
      setDirection(-1);
      lastActionRef.current = 'replace';
      if (hasNativeSubPath) {
        sdk.navigation.navigateSubPath?.(parent, { replace: true });
      } else {
        const store = getFallbackStore(sdk);
        store.stack[store.stack.length - 1] = parent;
        for (const cb of [...store.listeners]) cb(parent);
      }
      return;
    }
    void sdk.navigation.goBack();
  }, [sdk, hasNativeSubPath, canPopNativeOrFallback]);

  const parentSubPath = resolveParentSubPath ? resolveParentSubPath(subPath) : null;
  const canPopNow = canPopNativeOrFallback();
  const shouldRegisterBack = hasNativeSubPath
    ? !canPopNow && parentSubPath !== null
    : canPopNow || parentSubPath !== null;

  useEffect(() => {
    if (!shouldRegisterBack || !sdk.navigation.registerBackHandler) return;
    return sdk.navigation.registerBackHandler(() => {
      goBackSubRoute();
      return true;
    });
  }, [sdk, shouldRegisterBack, goBackSubRoute]);

  return {
    subPath,
    direction,
    pushSubPath,
    replaceSubPath,
    goBackSubRoute,
  };
}
