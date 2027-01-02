import sdkPkg from '../package.json';
import { normalizeSystemInsets, sameSystemInsets, ZERO_SYSTEM_INSETS } from './insets';
import {
  detectPlatform,
  resolveSystemLocale,
  type HostBridgeShellInfo,
  type HostLayoutMeta,
  type LocalePreference,
  type NavigationStateSnapshot,
  type PermissionEnsureOptions,
  type PermissionEnsureResult,
  type PlatformName,
  type RideModuleSdk,
  type RideShellPreferences,
  type RideThemeSnapshot,
  type SubscribeInsetsOptions,
  type SubPathNavigateOptions,
  type SystemInsets,
  type ThemePreference,
} from './types';

export type HostBridgeRpcKind =
  | 'navigation:navigateApp'
  | 'navigation:goBack'
  | 'preferences:setTheme'
  | 'preferences:setLocale'
  | 'permissions:check'
  | 'permissions:ensure'
  | 'permissions:openSettings'
  | 'layout:getInsets';

export interface HostBridgeEnvPayload {
  type: 'ride:env';
  theme: RideThemeSnapshot;
  locale: string;
  platform: PlatformName;
  shell?: HostBridgeShellInfo;
  insets?: SystemInsets;
  windowChromeTop?: number;
  keyboardAnimating?: boolean;
  navigation?: NavigationStateSnapshot;
  preferences?: RideShellPreferences;
  subPath?: string;
}

export type HostToModuleMessage =
  | HostBridgeEnvPayload
  | { type: 'ride:theme'; theme: RideThemeSnapshot }
  | { type: 'ride:locale'; locale: string }
  | {
      type: 'ride:insets';
      insets: SystemInsets;
      keyboardAnimating?: boolean;
      windowChromeTop?: number;
    }
  | { type: 'ride:nav-state'; navigation: NavigationStateSnapshot }
  | { type: 'ride:preferences'; preferences: RideShellPreferences }
  | { type: 'ride:subpath-sync'; subPath: string; replace?: boolean }
  | { type: 'ride:back'; reqId?: number }
  | { type: 'ride:router-back'; reqId?: number }
  | {
      type: 'ride:rpc-result';
      id: number;
      ok: boolean;
      result?: unknown;
      error?: string;
    };

export type ModuleToHostMessage =
  | { type: 'ride:ready'; sdkVersion?: string; routeSync?: boolean }
  | { type: 'ride:router-ready'; routerCanBack?: boolean; subPath?: string }
  | { type: 'ride:router-back-state'; routerCanBack: boolean }
  | { type: 'ride:back-state'; canHandleBack: boolean }
  | {
      type: 'ride:back-ack';
      reqId?: number;
      source?: 'sdk' | 'router';
      consumed: boolean;
      canHandleBack?: boolean;
      routerCanBack?: boolean;
    }
  | {
      type: 'ride:subpath';
      subPath: string;
      replace?: boolean;
      canHandleBack?: boolean;
      routerCanBack?: boolean;
    }
  | {
      type: 'ride:rpc';
      id: number;
      kind: HostBridgeRpcKind;
      payload?: unknown;
    };

interface RideInjectedSubframeRouter {
  getSubPath: () => string;
  canGoBack: () => boolean;
  navigate: (subPath: string, options?: SubPathNavigateOptions) => void;
  goBack: () => boolean;
  subscribe: (cb: (subPath: string) => void) => () => void;
}

const DEFAULT_PREFERENCES: RideShellPreferences = {
  theme: 'system',
  locale: 'system',
};

function normalizeChromeTop(raw: unknown): number {
  const num = Number(raw ?? 0);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

function normalizeTheme(raw: RideThemeSnapshot): RideThemeSnapshot {
  return {
    mode: raw.mode,
    nativeVibrancy: raw.nativeVibrancy,
    glassTier: raw.glassTier ?? (raw.nativeVibrancy ? 'native-vibrancy' : undefined),
  };
}

function detectInitialTheme(): RideThemeSnapshot {
  if (
    typeof window !== 'undefined' &&
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(prefers-color-scheme: dark)').matches
  ) {
    return { mode: 'dark' };
  }
  return { mode: 'light' };
}

const RPC_TIMEOUT_MS = 30_000;
const PERMISSION_ENSURE_TIMEOUT_MS = 130_000;

function isTargetableOrigin(origin: string | null): origin is string {
  return Boolean(
    origin &&
      origin !== 'null' &&
      (origin.startsWith('http://') ||
        origin.startsWith('https://') ||
        origin.startsWith('tauri://')),
  );
}

function normalizeSubPath(raw: string | undefined): string {
  const stripped = (raw ?? '').trim().replace(/^#/, '').trim();
  if (!stripped || stripped === '/') return '/';
  const qIdx = stripped.indexOf('?');
  const pathRaw = qIdx < 0 ? stripped : stripped.slice(0, qIdx);
  const queryRaw = qIdx < 0 ? '' : stripped.slice(qIdx);
  const cleanPath =
    !pathRaw || pathRaw === '/' ? '/' : pathRaw.startsWith('/') ? pathRaw : `/${pathRaw}`;
  const cleanQuery = queryRaw === '?' ? '' : queryRaw;
  return `${cleanPath}${cleanQuery}`;
}

function readInitialSubPath(embedded: boolean): string {
  if (typeof window === 'undefined') return '/';
  if (!embedded) {
    return normalizeSubPath(`${window.location.pathname}${window.location.search}`);
  }
  if (window.location.hash !== '' || (window.location.pathname === '/' && !window.location.search)) {
    return '/';
  }
  const params = new URLSearchParams(window.location.search);
  params.delete('v');
  const qs = params.toString();
  return normalizeSubPath(`${window.location.pathname}${qs ? `?${qs}` : ''}`);
}

/**
 * Non-blocking progressive-enhancement bridge between a cross-origin module web page
 * and the embedding Ride Tauri shell over standard `window.postMessage`.
 *
 * When opened standalone in a browser, returns immediately with browser defaults
 * (no blocking handshake). When embedded in a Ride host iframe, announces `ride:ready`
 * to `window.parent` and applies incremental host updates (theme, locale, insets,
 * host navigation, sub-path sync, and shell UI preferences).
 */
export function connectHostBridge(): RideModuleSdk {
  let nextId = 1;
  const hostSource: Window | null =
    typeof window !== 'undefined' && window.parent !== window ? window.parent : null;
  let hostOrigin: string | null = null;
  let currentPlatform: PlatformName = detectPlatform();
  let currentShellInfo: HostBridgeShellInfo | null = null;
  let currentTheme: RideThemeSnapshot = detectInitialTheme();
  let currentLocale: string = resolveSystemLocale();
  let currentNavState: NavigationStateSnapshot | null = null;
  let currentPreferences: RideShellPreferences = { ...DEFAULT_PREFERENCES };
  let hasHostPreferences = false;
  let currentInsets: SystemInsets = { ...ZERO_SYSTEM_INSETS };
  let currentWindowChromeTop = 0;
  let currentKeyboardAnimating = false;
  let lastSettledInsets: SystemInsets = currentInsets;
  let lastSettledWindowChromeTop = 0;

  const pending = new Map<
    number,
    {
      resolve: (value: unknown) => void;
      reject: (err: Error) => void;
      timer: ReturnType<typeof setTimeout>;
    }
  >();
  const queuedRpcs: Array<{ id: number; msg: ModuleToHostMessage }> = [];
  const themeListeners = new Set<(snap: RideThemeSnapshot) => void>();
  const localeListeners = new Set<(locale: string) => void>();
  const insetListeners = new Set<(insets: SystemInsets, meta: HostLayoutMeta) => void>();
  const frameInsetListeners = new Set<(insets: SystemInsets, meta: HostLayoutMeta) => void>();
  const navStateListeners = new Set<(state: NavigationStateSnapshot) => void>();
  const preferenceListeners = new Set<(prefs: RideShellPreferences) => void>();
  const subPathListeners = new Set<(subPath: string) => void>();
  const backHandlers: Array<() => boolean> = [];
  const injectedRouter: RideInjectedSubframeRouter | null =
    typeof window !== 'undefined'
      ? ((window as Window & { __RIDE_SUBFRAME_ROUTER__?: RideInjectedSubframeRouter })
          .__RIDE_SUBFRAME_ROUTER__ ?? null)
      : null;
  const subPathStack: string[] = [readInitialSubPath(hostSource !== null)];
  let userNavigatedSubPath = false;
  let pendingSubPathSync: { subPath: string; replace: boolean } | null = null;
  let lastSentCanHandleBack = false;

  const currentSubPath = (): string =>
    injectedRouter ? injectedRouter.getSubPath() : (subPathStack[subPathStack.length - 1] ?? '/');
  const notifySubPath = (): void => {
    const cur = currentSubPath();
    for (const cb of [...subPathListeners]) cb(cur);
  };
  const canHandleBack = (): boolean =>
    injectedRouter ? backHandlers.length > 0 : backHandlers.length > 0 || subPathStack.length > 1;

  const syncBackState = (force = false): void => {
    const next = canHandleBack();
    if (!hostSource || !isTargetableOrigin(hostOrigin)) return;
    if (!force && next === lastSentCanHandleBack) return;
    lastSentCanHandleBack = next;
    hostSource.postMessage(
      { type: 'ride:back-state', canHandleBack: next } satisfies ModuleToHostMessage,
      hostOrigin,
    );
  };

  const postSubPathToHost = (subPath: string, replace: boolean): void => {
    const nextCan = canHandleBack();
    lastSentCanHandleBack = nextCan;
    if (!hostSource) return;
    if (isTargetableOrigin(hostOrigin)) {
      pendingSubPathSync = null;
      hostSource.postMessage(
        { type: 'ride:subpath', subPath, replace, canHandleBack: nextCan } satisfies ModuleToHostMessage,
        hostOrigin,
      );
    } else {
      pendingSubPathSync = { subPath, replace };
    }
  };

  const navigateSubPath = (target: string, options?: SubPathNavigateOptions): void => {
    if (injectedRouter) {
      injectedRouter.navigate(target, options);
      return;
    }
    userNavigatedSubPath = true;
    const next = normalizeSubPath(target);
    const cur = currentSubPath();
    if (next === cur) return;
    const replace = Boolean(options?.replace);
    if (replace) {
      subPathStack[subPathStack.length - 1] = next;
    } else {
      subPathStack.push(next);
    }
    if (!hostSource && typeof window !== 'undefined' && typeof window.history?.pushState === 'function') {
      if (replace) {
        window.history.replaceState(null, '', next);
      } else {
        window.history.pushState(null, '', next);
      }
    }
    notifySubPath();
    postSubPathToHost(next, replace);
  };

  const onPopState = (): void => {
    if (hostSource || injectedRouter || typeof window === 'undefined') return;
    const next = normalizeSubPath(`${window.location.pathname}${window.location.search}`);
    if (subPathStack.length > 1 && subPathStack[subPathStack.length - 2] === next) {
      subPathStack.pop();
      notifySubPath();
    } else if (next !== currentSubPath()) {
      subPathStack[subPathStack.length - 1] = next;
      notifySubPath();
    }
  };

  const currentMeta = (): HostLayoutMeta => ({
    windowChromeTop: currentWindowChromeTop,
    keyboardAnimating: currentKeyboardAnimating,
  });

  const commitTheme = (raw: RideThemeSnapshot): void => {
    const next = normalizeTheme(raw);
    if (
      next.mode === currentTheme.mode &&
      next.nativeVibrancy === currentTheme.nativeVibrancy &&
      next.glassTier === currentTheme.glassTier
    ) {
      return;
    }
    currentTheme = next;
    for (const cb of [...themeListeners]) cb({ ...currentTheme });
  };

  const commitLocale = (raw: string): void => {
    if (!raw || raw === currentLocale) return;
    currentLocale = raw;
    for (const cb of [...localeListeners]) cb(currentLocale);
  };

  const commitPreferences = (next: RideShellPreferences): RideShellPreferences => {
    currentPreferences = { ...next };
    hasHostPreferences = true;
    for (const cb of [...preferenceListeners]) cb({ ...currentPreferences });
    return { ...currentPreferences };
  };

  const commitInsets = (
    rawInsets: SystemInsets | undefined,
    rawKeyboardAnimating: boolean | undefined,
    rawWindowChromeTop: number | undefined,
  ): void => {
    const next = normalizeSystemInsets(rawInsets);
    const nextWindowChromeTop =
      rawWindowChromeTop !== undefined
        ? normalizeChromeTop(rawWindowChromeTop)
        : currentWindowChromeTop;
    const nextAnimating = rawKeyboardAnimating ?? currentKeyboardAnimating;
    if (
      sameSystemInsets(next, currentInsets) &&
      nextWindowChromeTop === currentWindowChromeTop &&
      nextAnimating === currentKeyboardAnimating
    ) {
      return;
    }
    currentInsets = next;
    currentWindowChromeTop = nextWindowChromeTop;
    currentKeyboardAnimating = nextAnimating;
    const meta = currentMeta();
    for (const cb of [...frameInsetListeners]) {
      cb({ ...currentInsets }, meta);
    }
    if (
      !currentKeyboardAnimating &&
      (!sameSystemInsets(currentInsets, lastSettledInsets) ||
        currentWindowChromeTop !== lastSettledWindowChromeTop)
    ) {
      lastSettledInsets = currentInsets;
      lastSettledWindowChromeTop = currentWindowChromeTop;
      for (const cb of [...insetListeners]) {
        cb({ ...currentInsets }, meta);
      }
    }
  };

  const onMessage = (event: MessageEvent<HostToModuleMessage>): void => {
    if (!hostSource || event.source !== hostSource) {
      return;
    }
    const data = event.data;
    if (!data || typeof data !== 'object' || typeof data.type !== 'string') {
      return;
    }
    if (hostOrigin && event.origin !== hostOrigin) {
      return;
    }

    switch (data.type) {
      case 'ride:env': {
        if (!injectedRouter && typeof data.subPath === 'string' && !userNavigatedSubPath) {
          const envSub = normalizeSubPath(data.subPath);
          if (subPathStack.length === 1 && subPathStack[0] !== envSub) {
            subPathStack[0] = envSub;
            notifySubPath();
          }
        }
        if (isTargetableOrigin(event.origin)) {
          hostOrigin = event.origin;
          if (queuedRpcs.length > 0) {
            const batch = queuedRpcs.splice(0, queuedRpcs.length);
            for (const item of batch) {
              hostSource.postMessage(item.msg, hostOrigin);
            }
          }
          if (pendingSubPathSync) {
            const queued = pendingSubPathSync;
            pendingSubPathSync = null;
            postSubPathToHost(queued.subPath, queued.replace);
          } else {
            syncBackState(true);
          }
        }
        currentPlatform = data.platform;
        if (data.shell && typeof data.shell.id === 'string' && typeof data.shell.version === 'string') {
          currentShellInfo = { id: data.shell.id, version: data.shell.version };
        }
        commitTheme(data.theme);
        commitLocale(data.locale);
        commitInsets(data.insets, data.keyboardAnimating ?? false, data.windowChromeTop);
        if (data.navigation) {
          currentNavState = data.navigation;
          for (const cb of [...navStateListeners]) cb(currentNavState);
        }
        if (data.preferences) {
          commitPreferences(data.preferences);
        }
        break;
      }
      case 'ride:theme':
        commitTheme(data.theme);
        break;
      case 'ride:locale':
        commitLocale(data.locale);
        break;
      case 'ride:insets':
        commitInsets(data.insets, data.keyboardAnimating, data.windowChromeTop);
        break;
      case 'ride:nav-state':
        currentNavState = data.navigation;
        for (const cb of [...navStateListeners]) cb(currentNavState);
        break;
      case 'ride:preferences':
        commitPreferences(data.preferences);
        break;
      case 'ride:subpath-sync': {
        if (injectedRouter) break;
        const synced = normalizeSubPath(data.subPath);
        const cur = currentSubPath();
        if (synced !== cur) {
          userNavigatedSubPath = true;
          if (data.replace) {
            subPathStack[subPathStack.length - 1] = synced;
          } else if (subPathStack.length > 1 && subPathStack[subPathStack.length - 2] === synced) {
            subPathStack.pop();
          } else {
            subPathStack.push(synced);
          }
          notifySubPath();
        }
        syncBackState();
        break;
      }
      case 'ride:back': {
        let consumed = false;
        const snapshot = [...backHandlers];
        for (let i = snapshot.length - 1; i >= 0; i--) {
          if (snapshot[i]()) {
            consumed = true;
            break;
          }
        }
        if (!consumed && !injectedRouter && subPathStack.length > 1) {
          subPathStack.pop();
          consumed = true;
          const next = currentSubPath();
          notifySubPath();
          postSubPathToHost(next, true);
        }
        const nextCan = canHandleBack();
        lastSentCanHandleBack = nextCan;
        if (hostSource && isTargetableOrigin(hostOrigin)) {
          hostSource.postMessage(
            {
              type: 'ride:back-ack',
              ...(typeof data.reqId === 'number' ? { reqId: data.reqId } : {}),
              source: 'sdk',
              consumed,
              canHandleBack: nextCan,
            } satisfies ModuleToHostMessage,
            hostOrigin,
          );
        }
        break;
      }
      case 'ride:rpc-result': {
        const entry = pending.get(data.id);
        if (!entry) return;
        pending.delete(data.id);
        clearTimeout(entry.timer);
        if (data.ok) {
          entry.resolve(data.result);
        } else {
          entry.reject(new Error(data.error ?? 'Host bridge call failed'));
        }
        break;
      }
      default:
        break;
    }
  };

  const call = <T>(
    kind: HostBridgeRpcKind,
    payload?: unknown,
    timeoutMs = RPC_TIMEOUT_MS,
  ): Promise<T> => {
    if (!hostSource || typeof hostSource.postMessage !== 'function') {
      return Promise.reject(new Error('Ride host bridge is not connected'));
    }
    return new Promise<T>((resolve, reject) => {
      const id = nextId++;
      const msg: ModuleToHostMessage = { type: 'ride:rpc', id, kind, payload };
      const timer = setTimeout(() => {
        if (!pending.delete(id)) return;
        const idx = queuedRpcs.findIndex((item) => item.id === id);
        if (idx >= 0) queuedRpcs.splice(idx, 1);
        reject(new Error('Host bridge call timed out'));
      }, timeoutMs);
      pending.set(id, {
        resolve: (value) => resolve(value as T),
        reject,
        timer,
      });
      if (isTargetableOrigin(hostOrigin)) {
        hostSource.postMessage(msg, hostOrigin);
      } else {
        queuedRpcs.push({ id, msg });
      }
    });
  };

  if (typeof window !== 'undefined') {
    if (hostSource) {
      window.addEventListener('message', onMessage);
      hostSource.postMessage(
        {
          type: 'ride:ready',
          sdkVersion: sdkPkg.version,
          routeSync: true,
        } satisfies ModuleToHostMessage,
        '*',
      );
    } else {
      window.addEventListener('popstate', onPopState);
    }
  }

  return {
    theme: {
      getSnapshot: () => ({ ...currentTheme }),
      onChange: (cb) => {
        themeListeners.add(cb);
        return () => themeListeners.delete(cb);
      },
    },
    navigation: {
      navigateApp: (targetRoute, options) =>
        call('navigation:navigateApp', {
          targetRoute,
          ...(options?.push ? { push: true } : {}),
          ...(options?.title ? { title: options.title } : {}),
        }),
      goBack: () => {
        if (injectedRouter) {
          if (injectedRouter.canGoBack()) {
            injectedRouter.goBack();
            return Promise.resolve();
          }
          return call('navigation:goBack');
        }
        if (subPathStack.length > 1) {
          subPathStack.pop();
          const next = currentSubPath();
          if (
            !hostSource &&
            typeof window !== 'undefined' &&
            typeof window.history?.replaceState === 'function'
          ) {
            window.history.replaceState(null, '', next);
          }
          notifySubPath();
          postSubPathToHost(next, true);
          return Promise.resolve();
        }
        return call('navigation:goBack');
      },
      getState: () => currentNavState,
      subscribeState: (cb) => {
        navStateListeners.add(cb);
        if (currentNavState) cb(currentNavState);
        return () => navStateListeners.delete(cb);
      },
      registerBackHandler: (handler) => {
        backHandlers.push(handler);
        syncBackState();
        return () => {
          const idx = backHandlers.lastIndexOf(handler);
          if (idx >= 0) {
            backHandlers.splice(idx, 1);
          }
          syncBackState();
        };
      },
      getSubPath: currentSubPath,
      canGoBackSubPath: () =>
        injectedRouter ? injectedRouter.canGoBack() : subPathStack.length > 1,
      navigateSubPath,
      subscribeSubPath: (cb) => {
        if (injectedRouter) {
          return injectedRouter.subscribe(cb);
        }
        subPathListeners.add(cb);
        return () => subPathListeners.delete(cb);
      },
    },
    preferences: {
      get: () => ({ ...currentPreferences }),
      setTheme: async (theme: ThemePreference) => {
        const updated = await call<RideShellPreferences>('preferences:setTheme', { theme });
        return commitPreferences(updated);
      },
      setLocale: async (locale: LocalePreference) => {
        const updated = await call<RideShellPreferences>('preferences:setLocale', { locale });
        return commitPreferences(updated);
      },
      subscribe: (cb) => {
        preferenceListeners.add(cb);
        if (hasHostPreferences) cb({ ...currentPreferences });
        return () => preferenceListeners.delete(cb);
      },
    },
    permissions: {
      check: (permission: string) =>
        call<PermissionEnsureResult>('permissions:check', { permission }),
      ensure: (permission: string, options?: PermissionEnsureOptions) =>
        call<PermissionEnsureResult>(
          'permissions:ensure',
          {
            permission,
            ...(options?.mode ? { mode: options.mode } : {}),
            ...(options?.detail != null ? { detail: options.detail } : {}),
            ...(options?.guide ? { guide: true } : {}),
          },
          PERMISSION_ENSURE_TIMEOUT_MS,
        ),
      openSettings: (permission?: string, moduleId?: string) =>
        call<void>('permissions:openSettings', {
          ...(permission ? { permission } : {}),
          ...(moduleId ? { moduleId } : {}),
        }),
    },
    layout: {
      getSafeAreaInsets: () => ({
        top: currentInsets.top,
        right: currentInsets.right,
        bottom: currentInsets.bottom,
        left: currentInsets.left,
      }),
      getKeyboardHeight: () => currentInsets.ime,
      getWindowChromeTop: () => currentWindowChromeTop,
      isKeyboardAnimating: () => currentKeyboardAnimating,
      requestInsets: async () => {
        if (!hostSource || typeof hostSource.postMessage !== 'function') {
          return { ...currentInsets };
        }
        const res = await call<{
          insets?: SystemInsets;
          keyboardAnimating?: boolean;
          windowChromeTop?: number;
        }>('layout:getInsets');
        commitInsets(res?.insets, res?.keyboardAnimating, res?.windowChromeTop);
        return { ...currentInsets };
      },
      subscribeInsets: (
        cb: (insets: SystemInsets, meta: HostLayoutMeta) => void,
        opts?: SubscribeInsetsOptions,
      ) => {
        const targetSet = opts?.includeAnimationFrames ? frameInsetListeners : insetListeners;
        targetSet.add(cb);
        cb({ ...currentInsets }, currentMeta());
        return () => {
          targetSet.delete(cb);
        };
      },
      getPlatform: () => currentPlatform,
      getLocale: () => currentLocale,
      onLocaleChange: (cb) => {
        localeListeners.add(cb);
        return () => localeListeners.delete(cb);
      },
      getShellInfo: () => (currentShellInfo ? { ...currentShellInfo } : null),
    },
    dispose: () => {
      if (typeof window !== 'undefined') {
        window.removeEventListener('message', onMessage);
        window.removeEventListener('popstate', onPopState);
      }
      for (const [, entry] of pending) {
        entry.reject(new Error('Host bridge disposed'));
      }
      pending.clear();
      pendingSubPathSync = null;
      themeListeners.clear();
      localeListeners.clear();
      insetListeners.clear();
      frameInsetListeners.clear();
      navStateListeners.clear();
      preferenceListeners.clear();
      subPathListeners.clear();
      backHandlers.length = 0;
    },
  };
}
