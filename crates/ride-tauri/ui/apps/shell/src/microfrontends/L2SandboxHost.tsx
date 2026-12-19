import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import {
  detectPlatform,
  normalizeGuestSubPath,
  normalizeSystemInsets,
  type LocalePreference,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
  type SystemInsets,
} from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import { cn } from '@ride/ui';
import { ViewLayer } from '../components/ViewLayer';
import { hostApi, isTauriEnvironment, type SyncedUiModule } from '../state/hostApi';
import { attachSandboxChannel } from './sandboxChannel';
import {
  SandboxPoolManager,
  useSandboxPool,
  type L2HostAdapter,
  type SandboxSlot,
} from './SandboxPoolManager';

/** Raw window insets as the shell itself last applied them to :root
 *  (--safe-area-* / --keyboard-height inline styles). */
function readShellRawInsets(): SystemInsets {
  if (typeof window === 'undefined' || typeof document === 'undefined') {
    return normalizeSystemInsets(undefined);
  }
  const style = getComputedStyle(document.documentElement);
  const px = (name: string) => Number.parseFloat(style.getPropertyValue(name)) || 0;
  return normalizeSystemInsets({
    top: px('--safe-area-top'),
    right: px('--safe-area-right'),
    bottom: px('--safe-area-bottom'),
    left: px('--safe-area-left'),
    ime: px('--keyboard-height'),
  });
}

export interface L2SandboxHostProps {
  mod: SyncedUiModule | null;
  host?: L2HostAdapter;
  context: RideModuleContext;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  subPath?: string;
  routeParams?: Record<string, unknown>;
  className?: string;
  windowChromeTopPx?: number;
}

export function L2SandboxHost({
  mod,
  host,
  context,
  themeSnapshot,
  isCompact,
  subPath = '/',
  routeParams,
  className,
  windowChromeTopPx,
}: L2SandboxHostProps) {
  const resolvedRouteParams = routeParams ?? context.routeParams ?? {};
  const poolRuntime = useSandboxPool();
  const hostRef = useRef<L2HostAdapter | undefined>(host ?? poolRuntime?.host);
  hostRef.current = host ?? poolRuntime?.host;

  const platform = detectPlatform();
  const isMobile = platform === 'ios' || platform === 'android';
  const maxPool = isMobile ? 3 : isCompact ? 2 : 5;

  const localManagerRef = useRef<SandboxPoolManager | null>(null);
  if (!poolRuntime && !localManagerRef.current) {
    localManagerRef.current = new SandboxPoolManager(maxPool, {
      themeSnapshot,
      locale: context.locale ?? 'en',
      baseContext: context,
      platform,
      windowChromeTop: windowChromeTopPx,
    });
  }
  const manager = poolRuntime?.manager ?? localManagerRef.current!;

  useEffect(() => {
    if (!poolRuntime && localManagerRef.current) {
      return () => {
        localManagerRef.current?.dispose();
        localManagerRef.current = null;
      };
    }
    return undefined;
  }, [poolRuntime]);

  const slots = useSyncExternalStore(
    manager.subscribe,
    () => manager.getSlots(),
    () => manager.getSlots(),
  );

  // Iframe identities (slot key + src/version/sha) that have fired onLoad.
  // Keyed by iframe identity so a hot-reload remount re-gates its fade-in
  // instead of showing the fresh empty shell at full opacity.
  const [loadedFrames, setLoadedFrames] = useState<ReadonlySet<string>>(new Set());

  const rawInsetsRef = useRef<SystemInsets>(readShellRawInsets());
  const keyboardAnimatingRef = useRef(false);
  const iframeRefs = useRef(new Map<string, HTMLIFrameElement>());
  const lastPushedInsetsRef = useRef(new Map<string, string>());
  const effectiveWindowChromeTop = windowChromeTopPx ?? manager.getEnvironment().windowChromeTop;
  const windowChromeTopRef = useRef(effectiveWindowChromeTop);
  windowChromeTopRef.current = effectiveWindowChromeTop;

  const commitSlotInsets = (
    slot: SandboxSlot,
    insets: SystemInsets,
    windowChromeTop: number | undefined,
    animating: boolean,
    push: boolean,
  ): void => {
    slot.lastInsets = insets;
    slot.lastWindowChromeTop = windowChromeTop;
    const fingerprint = JSON.stringify({
      insets,
      windowChromeTop,
      keyboardAnimating: animating,
    });
    if (lastPushedInsetsRef.current.get(slot.key) === fingerprint) return;
    lastPushedInsetsRef.current.set(slot.key, fingerprint);
    if (push) {
      slot.channel?.pushInsets(insets, animating, windowChromeTop);
    }
  };

  const pushAllSlotInsets = (): void => {
    for (const slot of manager.getSlots()) {
      if (!slot.channel) continue;
      commitSlotInsets(
        slot,
        rawInsetsRef.current,
        windowChromeTopRef.current,
        keyboardAnimatingRef.current,
        true,
      );
    }
  };

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onNativeInsets = (ev: Event) => {
      rawInsetsRef.current = normalizeSystemInsets(
        (ev as CustomEvent<Partial<SystemInsets>>).detail,
      );
      keyboardAnimatingRef.current = document.documentElement.hasAttribute(
        'data-keyboard-animating',
      );
      pushAllSlotInsets();
    };
    window.addEventListener('ride:insets', onNativeInsets);
    return () => {
      window.removeEventListener('ride:insets', onNativeInsets);
    };
    // pushAllSlotInsets reads refs + manager only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manager]);

  // Per-frame IME forwarding: native WindowInsetsAnimation pushes only
  // the host :root --keyboard-height (plus the animating marker), with no
  // ride:insets event until settle. Observe the root style and forward each
  // frame so guests track the keyboard 1:1 without React re-renders.
  useEffect(() => {
    if (typeof window === 'undefined' || typeof MutationObserver === 'undefined') return undefined;
    const root = document.documentElement;
    const observer = new MutationObserver(() => {
      const ime = Number.parseFloat(root.style.getPropertyValue('--keyboard-height')) || 0;
      const animating = root.hasAttribute('data-keyboard-animating');
      if (ime === rawInsetsRef.current.ime && animating === keyboardAnimatingRef.current) return;
      keyboardAnimatingRef.current = animating;
      rawInsetsRef.current = { ...rawInsetsRef.current, ime };
      pushAllSlotInsets();
    });
    observer.observe(root, {
      attributes: true,
      attributeFilter: ['style', 'data-keyboard-animating'],
    });
    return () => observer.disconnect();
    // pushAllSlotInsets reads refs + manager only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manager]);

  useEffect(() => {
    pushAllSlotInsets();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [effectiveWindowChromeTop, mod]);

  const activeKey = mod?.id ?? null;

  useEffect(() => {
    manager.setMaxSize(maxPool);
  }, [manager, maxPool]);

  useEffect(() => {
    if (!poolRuntime) {
      manager.syncEnvironment({
        themeSnapshot,
        locale: context.locale ?? 'en',
        baseContext: context,
        platform,
        windowChromeTop: windowChromeTopPx,
      });
    }
  }, [poolRuntime, manager, themeSnapshot, context, platform, windowChromeTopPx]);

  useEffect(() => {
    if (!mod) return;
    manager.activate({
      mod,
      subPath,
      routeParams: resolvedRouteParams,
    });
  }, [manager, mod, subPath, resolvedRouteParams]);

  const handleRpc = async (
    slot: SandboxSlot,
    req: SandboxRpcRequest,
  ): Promise<unknown> => {
    const adapter = hostRef.current;

    switch (req.kind) {
      case 'ext:http': {
        const p = req.payload as {
          target?: string;
          method: string;
          path: string;
          query?: Record<string, string>;
          body?: unknown;
        };
        const target = !p.target || p.target === 'self' ? slot.mod.id : p.target;
        const doHttp = adapter?.moduleExtHttp ?? hostApi.moduleExtHttp;
        return await doHttp(slot.mod.id, target, p.method, p.path, p.query ?? {}, p.body);
      }
      case 'module:rpc': {
        const p = req.payload as {
          target?: string;
          channel?: string | null;
          request: unknown;
        };
        const target = !p.target || p.target === 'self' ? slot.mod.id : p.target;
        const doRpc = adapter?.moduleRpc ?? hostApi.moduleRpc;
        return await doRpc(slot.mod.id, target, p.request, p.channel ?? null);
      }
      case 'media:streamInfo':
        if (adapter?.mediaStreamInfo) {
          return (await adapter.mediaStreamInfo()) ?? null;
        }
        return isTauriEnvironment() ? await hostApi.mediaStreamInfo() : null;
      case 'context:get':
        return manager.buildSlotContext(slot);
      case 'navigation:pushSubPath': {
        const p = (req.payload ?? {}) as { subPath?: string; replace?: boolean };
        const next = normalizeGuestSubPath(p.subPath ?? '/');
        manager.updateSlotSubPath(slot.key, next);
        adapter?.onPushSubPath?.(slot.mod.id, next, { replace: p.replace });
        return null;
      }
      case 'navigation:navigateApp': {
        const p = req.payload as { targetRoute: string };
        await adapter?.navigateApp?.(p.targetRoute);
        return null;
      }
      case 'navigation:navigateModule': {
        const p = req.payload as {
          target: string;
          path?: string;
          params?: Record<string, unknown>;
        };
        await adapter?.navigateModule?.(p.target, p.path ?? '/', p.params ?? {});
        return null;
      }
      case 'navigation:goBack':
        await adapter?.goBack?.();
        return null;
      case 'navigation:getState':
        return (
          manager.getEnvironment().navigationState ?? {
            routes: [],
            activeAppPath: '/',
            activeNavKey: null,
            daemonLabel: '',
            daemonReady: true,
            connectionReady: true,
            pendingBundleCount: 0,
          }
        );
      case 'preferences:get':
        return manager.getEnvironment().preferences ?? { theme: 'system', locale: 'system' };
      case 'preferences:setTheme': {
        const p = req.payload as { theme: ThemePreference };
        await adapter?.setThemePreference?.(p.theme);
        return null;
      }
      case 'preferences:setLocale': {
        const p = req.payload as { locale: LocalePreference };
        await adapter?.setLocalePreference?.(p.locale);
        return null;
      }
      default:
        throw new Error(`Unsupported sandbox RPC: ${req.kind}`);
    }
  };

  const attachSlotChannel = (slot: SandboxSlot, iframe: HTMLIFrameElement) => {
    slot.channel?.dispose();
    const env = manager.getEnvironment();
    const initialInsets = rawInsetsRef.current;
    const initialWindowChromeTop = windowChromeTopRef.current;
    slot.channel = attachSandboxChannel({
      iframe,
      id: slot.mod.id,
      storageKey: slot.mod.storage_key,
      capabilities: slot.mod.ui.capabilities,
      themeSnapshot: env.themeSnapshot,
      context: manager.buildSlotContext(slot),
      platform,
      subPath: slot.subPath,
      navigationState: env.navigationState,
      preferences: env.preferences,
      insets: initialInsets,
      windowChromeTop: initialWindowChromeTop,
      keyboardAnimating: keyboardAnimatingRef.current,
      onStreamSubscribe: async (req, onEvent) => {
        const adapter = hostRef.current;
        const target = !req.target || req.target === 'self' ? slot.mod.id : req.target;
        const subFn =
          adapter?.moduleStreamSubscribe ??
          (isTauriEnvironment() ? hostApi.moduleStreamSubscribe : undefined);
        const unsubFn =
          adapter?.moduleStreamUnsubscribe ??
          (isTauriEnvironment() ? hostApi.moduleStreamUnsubscribe : undefined);
        if (!subFn) {
          return () => {};
        }
        const streamId = await subFn(
          slot.mod.id,
          target,
          req.channel,
          onEvent,
          req.filter,
        );
        return () => {
          void unsubFn?.(streamId).catch(() => {});
        };
      },
      onRequest: (req) => handleRpc(slot, req),
    });
    commitSlotInsets(
      slot,
      initialInsets,
      initialWindowChromeTop,
      keyboardAnimatingRef.current,
      false,
    );
  };

  useEffect(() => {
    if (typeof window === 'undefined') return undefined;
    const onRequestInit = (event: MessageEvent) => {
      if (!event.data || (event.data as { type?: string }).type !== 'ride:request-init') {
        return;
      }
      for (const slot of manager.getSlots()) {
        const iframe = iframeRefs.current.get(slot.key);
        if (iframe && event.source === iframe.contentWindow) {
          attachSlotChannel(slot, iframe);
          break;
        }
      }
    };
    window.addEventListener('message', onRequestInit);
    return () => window.removeEventListener('message', onRequestInit);
    // attachSlotChannel reads refs + manager only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manager]);

  if (slots.length === 0 && !mod) {
    return null;
  }

  return (
    <div
      data-testid="l2-sandbox-host-main"
      className={cn(
        'relative flex min-h-0 min-w-0 flex-1 overflow-hidden bg-transparent',
        className,
      )}
    >
      {slots.map((slot) => {
        const visible = slot.key === activeKey;
        const frameKey = `${slot.key}:${slot.src}:${slot.mod.version}:${slot.mod.ui_sha256 ?? ''}:${slot.mod.ui.remote_url ?? ''}`;
        const loaded = loadedFrames.has(frameKey);
        return (
          <ViewLayer
            key={slot.key}
            active={visible}
            shown={visible && loaded}
            testId={`l2-sandbox-slot-${slot.mod.storage_key}`}
          >
            <iframe
              key={frameKey}
              ref={(el) => {
                if (el) {
                  iframeRefs.current.set(slot.key, el);
                } else {
                  iframeRefs.current.delete(slot.key);
                }
              }}
              data-testid={`l2-sandbox-iframe-${slot.mod.storage_key}`}
              title={slot.mod.id}
              src={slot.src}
              allow="clipboard-write"
              sandbox={
                slot.remoteUiUrl
                  ? 'allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox'
                  : 'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox'
              }
              onLoad={(event) => {
                setLoadedFrames((prev) => {
                  if (prev.has(frameKey)) return prev;
                  const next = new Set(prev);
                  next.add(frameKey);
                  return next;
                });
                attachSlotChannel(slot, event.currentTarget);
              }}
              className="h-full min-h-0 w-full flex-1 border-0 bg-transparent"
              style={{ backgroundColor: 'transparent' }}
            />
          </ViewLayer>
        );
      })}
    </div>
  );
}
