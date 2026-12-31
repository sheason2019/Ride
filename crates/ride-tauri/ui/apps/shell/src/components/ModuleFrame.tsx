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
}

export interface ModuleFrameProps {
  mod: SyncedUiModule | null;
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
 * Incremental shell capabilities (theme, locale, insets, navigation, shell UI
 * preferences) are exchanged directly over `window.postMessage` with exact
 * `event.source` and `targetOrigin` checks.
 */
export function ModuleFrame({
  mod,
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
  const src = mod ? resolveModuleEntryUrl(mod, undefined, subPath, allowedCentralUrl) : '';
  const targetOrigin = resolveModuleOrigin(src);
  const frameKey = mod
    ? `${mod.id}:${src}:${mod.version}:${mod.ui_sha256 ?? ''}:${mod.host_role}`
    : null;

  const [loadedFrameKey, setLoadedFrameKey] = useState<string | null>(null);
  const [guestCanHandleBack, setGuestCanHandleBack] = useState(false);
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const frameKeyRef = useRef(frameKey);
  frameKeyRef.current = frameKey;
  const frameLoadedRef = useRef(false);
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
    });
    if (sent) {
      lastPushedInsetsRef.current = JSON.stringify({
        insets,
        windowChromeTop: chromeTop,
        keyboardAnimating: animating,
      });
    }
  }, [platform, postToFrame]);

  useEffect(() => {
    frameLoadedRef.current = false;
    lastPushedInsetsRef.current = null;
    setGuestCanHandleBack(false);
  }, [frameKey]);

  useBackHandler(() => postToFrame({ type: 'ride:back' }), active && guestCanHandleBack);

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
        frameLoadedRef.current = true;
        if (frameKeyRef.current) {
          setLoadedFrameKey(frameKeyRef.current);
        }
        pushEnv();
        return;
      }
      if (data.type === 'ride:back-state') {
        setGuestCanHandleBack(Boolean(data.canHandleBack));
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
  }, [mod, pushEnv]);

  const loaded = loadedFrameKey === frameKey;
  const shown = Boolean(mod && frameKey && src && active && loaded);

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
  }, [shown, frameKey]);

  if (!mod || !frameKey) {
    return null;
  }

  if (!src) {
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
          key={frameKey}
          ref={iframeRef}
          data-testid={`module-frame-iframe-${mod.storage_key}`}
          title={mod.id}
          src={src || undefined}
          sandbox={MODULE_IFRAME_SANDBOX}
          allow="clipboard-write"
          onLoad={() => {
            frameLoadedRef.current = true;
            setLoadedFrameKey(frameKey);
            pushEnv();
          }}
          className="h-full min-h-0 w-full flex-1 border-0 bg-transparent"
          style={{ backgroundColor: 'transparent', colorScheme: themeSnapshot.mode }}
        />
      </ViewLayer>
    </div>
  );
}
