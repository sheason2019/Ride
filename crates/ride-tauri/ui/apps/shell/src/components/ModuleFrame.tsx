import { useCallback, useEffect, useRef, useState } from 'react';
import {
  detectPlatform,
  normalizeSystemInsets,
  type HostBridgeShellInfo,
  type HostToModuleMessage,
  type LocalePreference,
  type ModuleToHostMessage,
  type NavigateAppOptions,
  type NavigationStateSnapshot,
  type PermissionEnsureOptions,
  type PermissionEnsureResult,
  type RideShellPreferences,
  type RideThemeSnapshot,
  type SystemInsets,
  type ThemePreference,
} from '@ride/sdk';
import { ViewLayer, cn } from '@ride/ui';
import { resolveModuleEntryUrl, type SyncedUiModule } from '../state/hostApi';
import { normalizeRouteSubPath } from '../state/moduleRoutes';
import { useBackHandler } from '../state/backStack';
import {
  getKeyboardAnimatingSnapshot,
  getViewportInsetsSnapshot,
  subscribeViewportInsets,
} from '../state/useViewportInsets';

export const MODULE_IFRAME_SANDBOX =
  'allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox allow-downloads';

const DEFAULT_PREFERENCES: RideShellPreferences = {
  theme: 'system',
  locale: 'system',
};

export interface ModuleFrameHostActions {
  navigateApp?: (route: string, options?: NavigateAppOptions) => Promise<void>;
  goBack?: () => Promise<void>;
  setTheme?: (theme: ThemePreference) => Promise<RideShellPreferences | void>;
  setLocale?: (locale: LocalePreference) => Promise<RideShellPreferences | void>;
  ensurePermission?: (
    moduleId: string,
    permission: string,
    options?: PermissionEnsureOptions,
  ) => Promise<PermissionEnsureResult>;
  openPermissionSettings?: (moduleId: string, permission?: string) => Promise<void>;
  onGuestSubPathChange?: (subPath: string, replace: boolean) => void;
  onUnconsumedBack?: () => void;
}

export interface ModuleFrameProps {
  mod: SyncedUiModule | null;
  instanceKey?: string;
  subPath?: string;
  active?: boolean;
  host?: ModuleFrameHostActions;
  themeSnapshot: RideThemeSnapshot;
  locale: string;
  navigationState?: NavigationStateSnapshot;
  preferences?: RideShellPreferences;
  shellInfo?: HostBridgeShellInfo;
  windowChromeTopPx?: number;
  allowedCentralUrl?: string | null;
  className?: string;
}

export function resolveModuleOrigin(rawUrl: string | null | undefined): string | null {
  if (typeof rawUrl !== 'string') return null;
  const trimmed = rawUrl.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return null;
    }
    if (!parsed.origin || parsed.origin === 'null') {
      return null;
    }
    return parsed.origin;
  } catch {
    return null;
  }
}

function formatBridgeError(err: unknown): string {
  if (err instanceof Error) return err.message;
  if (
    typeof err === 'object' &&
    err !== null &&
    'message' in err &&
    typeof (err as { message?: unknown }).message === 'string' &&
    (err as { message: string }).message.length > 0
  ) {
    return (err as { message: string }).message;
  }
  return String(err);
}

function parseThemePreference(raw: unknown): ThemePreference {
  if (raw === 'system' || raw === 'light' || raw === 'dark') {
    return raw;
  }
  throw new Error(`Invalid theme preference: ${String(raw)}`);
}

function parseLocalePreference(raw: unknown): LocalePreference {
  if (raw === 'system' || raw === 'en' || raw === 'zh') {
    return raw;
  }
  throw new Error(`Invalid locale preference: ${String(raw)}`);
}

/**
 * Single cross-origin module iframe host.
 *
 * Isolation comes from per-module HTTP(S) subdomain origins plus the standard
 * HTML `sandbox` attribute (blocking top-level navigation and native modals).
 * Incremental shell capabilities (theme, locale, insets, navigation, sub-path
 * sync, shell UI preferences) are exchanged directly over `window.postMessage`
 * with exact `event.source` and `targetOrigin` checks.
 */
export function ModuleFrame({
  mod,
  instanceKey,
  subPath,
  active = true,
  host,
  themeSnapshot,
  locale,
  navigationState,
  preferences,
  shellInfo,
  windowChromeTopPx,
  allowedCentralUrl,
  className,
}: ModuleFrameProps) {
  const platform = detectPlatform();
  const normalizedSubPath = normalizeRouteSubPath(subPath);
  const candidateUrl = mod
    ? resolveModuleEntryUrl(mod, undefined, normalizedSubPath, allowedCentralUrl)
    : '';
  const identityKey = mod
    ? `${instanceKey ?? mod.id}:${mod.id}:${mod.version}:${mod.ui_sha256 ?? ''}:${mod.host_role}:${mod.origin_url}`
    : null;

  const [frameState, setFrameState] = useState<{
    identityKey: string | null;
    iframeSrc: string;
    legacySeq: number;
  }>({ identityKey, iframeSrc: candidateUrl, legacySeq: 0 });
  if (frameState.identityKey !== identityKey) {
    setFrameState({ identityKey, iframeSrc: candidateUrl, legacySeq: 0 });
  }
  const iframeSrc = frameState.identityKey === identityKey ? frameState.iframeSrc : candidateUrl;
  const iframeDomKey = identityKey
    ? `${identityKey}:${frameState.identityKey === identityKey ? frameState.legacySeq : 0}`
    : null;
  const targetOrigin = resolveModuleOrigin(iframeSrc || candidateUrl);

  const [loadedFrameKey, setLoadedFrameKey] = useState<string | null>(null);
  const [sdkCanHandleBack, setSdkCanHandleBack] = useState(false);
  const [routerCanHandleBack, setRouterCanHandleBack] = useState(false);
  const sdkCanBackRef = useRef(false);
  const routerCanBackRef = useRef(false);
  const updateSdkCanBack = useCallback((next: boolean) => {
    sdkCanBackRef.current = next;
    setSdkCanHandleBack(next);
  }, []);
  const updateRouterCanBack = useCallback((next: boolean) => {
    routerCanBackRef.current = next;
    setRouterCanHandleBack(next);
  }, []);
  const guestCanHandleBack = sdkCanHandleBack || routerCanHandleBack;
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const identityKeyRef = useRef(identityKey);
  identityKeyRef.current = identityKey;
  const iframeDomKeyRef = useRef(iframeDomKey);
  iframeDomKeyRef.current = iframeDomKey;
  const frameLoadedRef = useRef(false);
  const guestRouteSyncRef = useRef(false);
  const subPathRef = useRef(normalizedSubPath);
  subPathRef.current = normalizedSubPath;
  const lastSyncedSubPathRef = useRef(normalizedSubPath);
  const candidateUrlRef = useRef(candidateUrl);
  candidateUrlRef.current = candidateUrl;
  const allowedCentralUrlRef = useRef(allowedCentralUrl);
  allowedCentralUrlRef.current = allowedCentralUrl;
  const backReqSeqRef = useRef(0);
  const pendingBackReqIdRef = useRef<number | null>(null);
  const lastIdentityForResetRef = useRef<string | null>(null);
  const activeRef = useRef(active);
  activeRef.current = active;
  const lastPushedInsetsRef = useRef<string | null>(null);
  const hostRef = useRef(host);
  hostRef.current = host;
  const themeRef = useRef(themeSnapshot);
  themeRef.current = themeSnapshot;
  const localeRef = useRef(locale);
  localeRef.current = locale;
  const navRef = useRef(navigationState);
  navRef.current = navigationState;
  const prefsRef = useRef(preferences);
  prefsRef.current = preferences;
  const shellInfoRef = useRef(shellInfo);
  shellInfoRef.current = shellInfo;
  const chromeTopRef = useRef(windowChromeTopPx);
  chromeTopRef.current = windowChromeTopPx;
  const targetOriginRef = useRef(targetOrigin);
  targetOriginRef.current = targetOrigin;

  const postToFrame = useCallback((message: HostToModuleMessage): boolean => {
    const win = iframeRef.current?.contentWindow;
    const origin = targetOriginRef.current;
    if (!win || !origin) return false;
    win.postMessage(message, origin);
    return true;
  }, []);

  const pushInsets = useCallback(
    (insets: SystemInsets, animating: boolean, chromeTop: number | undefined): void => {
      const normalized = normalizeSystemInsets(insets);
      const fingerprint = JSON.stringify({
        insets: normalized,
        windowChromeTop: chromeTop,
        keyboardAnimating: animating,
      });
      if (lastPushedInsetsRef.current === fingerprint) return;
      if (
        postToFrame({
          type: 'ride:insets',
          insets: normalized,
          keyboardAnimating: animating,
          windowChromeTop: chromeTop,
        }) &&
        frameLoadedRef.current
      ) {
        lastPushedInsetsRef.current = fingerprint;
      }
    },
    [postToFrame],
  );

  const pushEnv = useCallback((): void => {
    const insets = normalizeSystemInsets(getViewportInsetsSnapshot());
    const animating = getKeyboardAnimatingSnapshot();
    const chromeTop = chromeTopRef.current;
    const theme = themeRef.current;
    const sent = postToFrame({
      type: 'ride:env',
      theme: {
        mode: theme.mode,
        nativeVibrancy: theme.nativeVibrancy,
        glassTier: theme.glassTier,
      },
      locale: localeRef.current,
      platform,
      ...(shellInfoRef.current ? { shell: { ...shellInfoRef.current } } : {}),
      insets,
      windowChromeTop: chromeTop,
      keyboardAnimating: animating,
      navigation: navRef.current,
      preferences: prefsRef.current ? { ...prefsRef.current } : undefined,
      subPath: subPathRef.current,
    });
    if (sent) {
      lastSyncedSubPathRef.current = subPathRef.current;
      lastPushedInsetsRef.current = JSON.stringify({
        insets,
        windowChromeTop: chromeTop,
        keyboardAnimating: animating,
      });
    }
  }, [platform, postToFrame]);

  useEffect(() => {
    frameLoadedRef.current = false;
    guestRouteSyncRef.current = false;
    lastPushedInsetsRef.current = null;
    pendingBackReqIdRef.current = null;
    if (lastIdentityForResetRef.current !== identityKey) {
      lastIdentityForResetRef.current = identityKey;
      lastSyncedSubPathRef.current = subPathRef.current;
    }
    updateSdkCanBack(false);
    updateRouterCanBack(false);
  }, [iframeDomKey, identityKey, updateSdkCanBack, updateRouterCanBack]);

  useEffect(() => {
    if (!mod || !identityKey || !candidateUrl) return;
    if (normalizedSubPath === lastSyncedSubPathRef.current) return;
    if (guestRouteSyncRef.current) {
      lastSyncedSubPathRef.current = normalizedSubPath;
      postToFrame({ type: 'ride:subpath-sync', subPath: normalizedSubPath });
    } else if (frameLoadedRef.current) {
      lastSyncedSubPathRef.current = normalizedSubPath;
      setFrameState((prev) =>
        prev.identityKey === identityKey
          ? { ...prev, iframeSrc: candidateUrl, legacySeq: prev.legacySeq + 1 }
          : { identityKey, iframeSrc: candidateUrl, legacySeq: 0 },
      );
    }
  }, [mod, identityKey, normalizedSubPath, candidateUrl, postToFrame]);

  useBackHandler(() => {
    const reqId = ++backReqSeqRef.current;
    if (sdkCanBackRef.current) {
      pendingBackReqIdRef.current = reqId;
      const sent = postToFrame({ type: 'ride:back', reqId });
      if (!sent) pendingBackReqIdRef.current = null;
      return sent;
    }
    if (routerCanBackRef.current) {
      pendingBackReqIdRef.current = reqId;
      const sent = postToFrame({ type: 'ride:router-back', reqId });
      if (!sent) pendingBackReqIdRef.current = null;
      return sent;
    }
    return false;
  }, active && guestCanHandleBack);

  useEffect(() => {
    if (!mod) return undefined;
    return subscribeViewportInsets(() => {
      pushInsets(
        getViewportInsetsSnapshot(),
        getKeyboardAnimatingSnapshot(),
        chromeTopRef.current,
      );
    }, true);
  }, [mod, pushInsets]);

  useEffect(() => {
    if (!mod) return;
    pushInsets(getViewportInsetsSnapshot(), getKeyboardAnimatingSnapshot(), windowChromeTopPx);
  }, [mod, windowChromeTopPx, pushInsets]);

  useEffect(() => {
    if (!mod) return;
    postToFrame({
      type: 'ride:theme',
      theme: {
        mode: themeSnapshot.mode,
        nativeVibrancy: themeSnapshot.nativeVibrancy,
        glassTier: themeSnapshot.glassTier,
      },
    });
  }, [mod, themeSnapshot, postToFrame]);

  useEffect(() => {
    if (!mod) return;
    postToFrame({ type: 'ride:locale', locale });
  }, [mod, locale, postToFrame]);

  useEffect(() => {
    if (!mod || !navigationState) return;
    postToFrame({ type: 'ride:nav-state', navigation: navigationState });
  }, [mod, navigationState, postToFrame]);

  useEffect(() => {
    if (!mod || !preferences) return;
    postToFrame({ type: 'ride:preferences', preferences: { ...preferences } });
  }, [mod, preferences, postToFrame]);

  useEffect(() => {
    if (typeof window === 'undefined' || !mod) return undefined;

    const handleRpc = async (kind: string, payload: unknown): Promise<unknown> => {
      const actions = hostRef.current;
      switch (kind) {
        case 'navigation:navigateApp': {
          const p = (payload ?? {}) as { targetRoute?: unknown; push?: unknown; title?: unknown };
          if (typeof p.targetRoute !== 'string') {
            throw new Error('Invalid navigation targetRoute');
          }
          const navOpts: NavigateAppOptions = {};
          if (p.push === true) navOpts.push = true;
          if (typeof p.title === 'string' && p.title.trim()) navOpts.title = p.title.trim();
          if (navOpts.push || navOpts.title) {
            await actions?.navigateApp?.(p.targetRoute, navOpts);
          } else {
            await actions?.navigateApp?.(p.targetRoute);
          }
          return null;
        }
        case 'navigation:goBack':
          await actions?.goBack?.();
          return null;
        case 'preferences:setTheme': {
          const p = (payload ?? {}) as { theme?: unknown };
          const theme = parseThemePreference(p.theme);
          if (!actions?.setTheme) {
            throw new Error('Host theme preference updates are unavailable');
          }
          const authoritative = await actions.setTheme(theme);
          const next: RideShellPreferences = authoritative
            ? { ...authoritative }
            : { ...(prefsRef.current ?? DEFAULT_PREFERENCES), theme };
          prefsRef.current = next;
          return next;
        }
        case 'preferences:setLocale': {
          const p = (payload ?? {}) as { locale?: unknown };
          const nextLocale = parseLocalePreference(p.locale);
          if (!actions?.setLocale) {
            throw new Error('Host locale preference updates are unavailable');
          }
          const authoritative = await actions.setLocale(nextLocale);
          const next: RideShellPreferences = authoritative
            ? { ...authoritative }
            : { ...(prefsRef.current ?? DEFAULT_PREFERENCES), locale: nextLocale };
          prefsRef.current = next;
          return next;
        }
        case 'permissions:check': {
          const p = (payload ?? {}) as { permission?: unknown };
          if (typeof p.permission !== 'string' || !p.permission.trim()) {
            throw new Error('Invalid permission');
          }
          if (!actions?.ensurePermission) {
            throw new Error('Host permission queries are unavailable');
          }
          return actions.ensurePermission(mod.id, p.permission.trim(), { mode: 'check' });
        }
        case 'permissions:ensure': {
          const p = (payload ?? {}) as {
            permission?: unknown;
            mode?: unknown;
            detail?: unknown;
            guide?: unknown;
          };
          if (typeof p.permission !== 'string' || !p.permission.trim()) {
            throw new Error('Invalid permission');
          }
          if (!actions?.ensurePermission) {
            throw new Error('Host permission queries are unavailable');
          }
          return actions.ensurePermission(mod.id, p.permission.trim(), {
            mode: p.mode === 'check' ? 'check' : 'ensure',
            ...(typeof p.detail === 'string' ? { detail: p.detail } : {}),
            ...(p.guide === true ? { guide: true } : {}),
          });
        }
        case 'permissions:openSettings': {
          const p = (payload ?? {}) as { permission?: unknown; moduleId?: unknown };
          const targetModuleId =
            typeof p.moduleId === 'string' && p.moduleId.trim() ? p.moduleId.trim() : mod.id;
          const permission =
            typeof p.permission === 'string' && p.permission.trim()
              ? p.permission.trim()
              : undefined;
          if (actions?.openPermissionSettings) {
            await actions.openPermissionSettings(targetModuleId, permission);
          } else {
            const base = `/central/modules/${encodeURIComponent(targetModuleId)}`;
            const route = permission
              ? `${base}?permission=${encodeURIComponent(permission)}`
              : base;
            await actions?.navigateApp?.(route);
          }
          return null;
        }
        case 'layout:getInsets':
          return {
            insets: normalizeSystemInsets(getViewportInsetsSnapshot()),
            keyboardAnimating: getKeyboardAnimatingSnapshot(),
            windowChromeTop: chromeTopRef.current,
          };
        default:
          throw new Error(`Unsupported host bridge request: ${kind}`);
      }
    };

    const onMessage = (event: MessageEvent<ModuleToHostMessage>): void => {
      const iframe = iframeRef.current;
      const expectedOrigin = targetOriginRef.current;
      if (!iframe || !expectedOrigin) return;
      if (event.source !== iframe.contentWindow || event.origin !== expectedOrigin) {
        return;
      }
      const data = event.data;
      if (!data || typeof data !== 'object' || typeof data.type !== 'string') return;
      if (data.type === 'ride:ready') {
        guestRouteSyncRef.current = guestRouteSyncRef.current || Boolean(data.routeSync);
        frameLoadedRef.current = true;
        if (iframeDomKeyRef.current) {
          setLoadedFrameKey(iframeDomKeyRef.current);
        }
        pushEnv();
        if (
          !guestRouteSyncRef.current &&
          subPathRef.current !== lastSyncedSubPathRef.current &&
          candidateUrlRef.current
        ) {
          const latestSub = subPathRef.current;
          const latestUrl = candidateUrlRef.current;
          lastSyncedSubPathRef.current = latestSub;
          setFrameState((prev) =>
            prev.identityKey === identityKeyRef.current
              ? { ...prev, iframeSrc: latestUrl, legacySeq: prev.legacySeq + 1 }
              : prev,
          );
        }
        return;
      }
      if (data.type === 'ride:router-ready') {
        guestRouteSyncRef.current = true;
        updateRouterCanBack(Boolean(data.routerCanBack));
        if (
          typeof data.subPath === 'string' &&
          subPathRef.current === lastSyncedSubPathRef.current
        ) {
          const cleanSub = normalizeRouteSubPath(data.subPath);
          if (
            cleanSub !== subPathRef.current &&
            resolveModuleEntryUrl(mod, undefined, cleanSub, allowedCentralUrlRef.current)
          ) {
            lastSyncedSubPathRef.current = cleanSub;
            subPathRef.current = cleanSub;
            hostRef.current?.onGuestSubPathChange?.(cleanSub, true);
          }
        }
        pushEnv();
        return;
      }
      if (data.type === 'ride:router-back-state') {
        guestRouteSyncRef.current = true;
        updateRouterCanBack(Boolean(data.routerCanBack));
        return;
      }
      if (data.type === 'ride:subpath' && typeof data.subPath === 'string') {
        const cleanSub = normalizeRouteSubPath(data.subPath);
        if (!resolveModuleEntryUrl(mod, undefined, cleanSub, allowedCentralUrlRef.current)) {
          return;
        }
        lastSyncedSubPathRef.current = cleanSub;
        subPathRef.current = cleanSub;
        if (typeof data.routerCanBack === 'boolean') {
          updateRouterCanBack(data.routerCanBack);
        }
        if (typeof data.canHandleBack === 'boolean') {
          updateSdkCanBack(data.canHandleBack);
        }
        hostRef.current?.onGuestSubPathChange?.(cleanSub, Boolean(data.replace));
        return;
      }
      if (data.type === 'ride:back-state') {
        updateSdkCanBack(Boolean(data.canHandleBack));
        return;
      }
      if (data.type === 'ride:back-ack') {
        if (typeof data.canHandleBack === 'boolean') {
          updateSdkCanBack(data.canHandleBack);
        }
        if (typeof data.routerCanBack === 'boolean') {
          updateRouterCanBack(data.routerCanBack);
        }
        if (typeof data.reqId === 'number' && data.reqId !== pendingBackReqIdRef.current) {
          return;
        }
        pendingBackReqIdRef.current = null;
        if (data.consumed === false && activeRef.current) {
          if (data.source !== 'router' && routerCanBackRef.current) {
            const nextReqId =
              typeof data.reqId === 'number' ? data.reqId : ++backReqSeqRef.current;
            pendingBackReqIdRef.current = nextReqId;
            if (!postToFrame({ type: 'ride:router-back', reqId: nextReqId })) {
              pendingBackReqIdRef.current = null;
            }
          } else {
            hostRef.current?.onUnconsumedBack?.();
          }
        }
        return;
      }
      if (data.type === 'ride:rpc' && typeof data.id === 'number' && typeof data.kind === 'string') {
        const reqId = data.id;
        void handleRpc(data.kind, data.payload).then(
          (result) => {
            if (iframeRef.current === iframe && targetOriginRef.current === expectedOrigin) {
              iframe.contentWindow?.postMessage(
                { type: 'ride:rpc-result', id: reqId, ok: true, result } satisfies HostToModuleMessage,
                expectedOrigin,
              );
            }
          },
          (err) => {
            if (iframeRef.current === iframe && targetOriginRef.current === expectedOrigin) {
              iframe.contentWindow?.postMessage(
                {
                  type: 'ride:rpc-result',
                  id: reqId,
                  ok: false,
                  error: formatBridgeError(err),
                } satisfies HostToModuleMessage,
                expectedOrigin,
              );
            }
          },
        );
      }
    };

    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [mod, pushEnv, postToFrame, updateSdkCanBack, updateRouterCanBack]);

  const loaded = loadedFrameKey === iframeDomKey;
  const shown = Boolean(mod && iframeDomKey && iframeSrc && active && loaded);

  // Cross-origin iframes loaded while hidden inside macOS WKWebView can defer
  // committing their GPU backing layer until a geometry/compositor tick fires.
  useEffect(() => {
    if (!shown || typeof document === 'undefined' || typeof requestAnimationFrame === 'undefined') {
      return undefined;
    }
    let rafId = 0;
    const nudgeFramePaint = () => {
      if (rafId) cancelAnimationFrame(rafId);
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        const iframe = iframeRef.current;
        if (!iframe) return;
        iframe.style.transform = 'translateZ(0)';
        void iframe.offsetHeight;
        iframe.style.transform = '';
      });
    };
    nudgeFramePaint();
    const onForeground = () => {
      if (document.visibilityState === 'visible') {
        nudgeFramePaint();
      }
    };
    document.addEventListener('visibilitychange', onForeground);
    window.addEventListener('focus', onForeground);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      document.removeEventListener('visibilitychange', onForeground);
      window.removeEventListener('focus', onForeground);
    };
  }, [shown, iframeDomKey]);

  if (!mod || !identityKey || !iframeDomKey) {
    return null;
  }

  if (!candidateUrl || !iframeSrc) {
    return (
      <div
        data-testid="module-frame-invalid-url"
        className={cn(
          'flex min-h-0 min-w-0 flex-1 items-center justify-center p-6 text-center text-sm text-destructive',
          className,
        )}
      >
        <span>Blocked disallowed or invalid module URL for {mod.id}</span>
      </div>
    );
  }

  return (
    <div
      data-testid="module-frame-host"
      className={cn(
        'relative flex min-h-0 min-w-0 flex-1 overflow-hidden bg-transparent',
        className,
      )}
    >
      <ViewLayer active={active} shown={shown} testId={`module-frame-slot-${mod.storage_key}`}>
        <iframe
          key={iframeDomKey}
          ref={iframeRef}
          data-testid={`module-frame-iframe-${mod.storage_key}`}
          title={mod.id}
          src={iframeSrc || undefined}
          sandbox={MODULE_IFRAME_SANDBOX}
          allow="clipboard-write"
          onLoad={() => {
            frameLoadedRef.current = true;
            setLoadedFrameKey(iframeDomKey);
            pushEnv();
          }}
          className="h-full min-h-0 w-full flex-1 border-0 bg-transparent"
          style={{ backgroundColor: 'transparent', colorScheme: themeSnapshot.mode }}
        />
      </ViewLayer>
    </div>
  );
}
