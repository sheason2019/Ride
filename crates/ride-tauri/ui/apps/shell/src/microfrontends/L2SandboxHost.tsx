import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import {
  attachSandboxChannel,
  computeRemainingInsets,
  createHostModuleSdk,
  detectPlatform,
  hostApi,
  isTauriEnvironment,
  normalizeSystemInsets,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
  type SandboxShortcutEvent,
  type SyncedUiModule,
  type SystemInsets,
} from '@ride/sdk';
import { cn } from '@ride/ui';
import { ViewLayer } from '../components/ViewLayer';
import { dispatchWindowShortcut, SandboxPoolManager, useSandboxPool, type SandboxSlot } from './SandboxPoolManager';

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
  sdk?: RideModuleSdk;
  context: RideModuleContext;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  subPath?: string;
  routeParams?: Record<string, unknown>;
  scope?: string;
  className?: string;
  chromeTopPx?: number;
  onShortcut?: (shortcut: SandboxShortcutEvent) => void;
}

export function L2SandboxHost({
  mod,
  sdk,
  context,
  themeSnapshot,
  isCompact,
  subPath = '/',
  routeParams,
  scope = 'default',
  className,
  chromeTopPx,
  onShortcut,
}: L2SandboxHostProps) {
  const resolvedRouteParams = routeParams ?? context.routeParams ?? {};
  const poolRuntime = useSandboxPool();
  const platform = sdk?.layout.getPlatform() ?? detectPlatform();
  const isMobile = platform === 'ios' || platform === 'android';
  const maxPool = isMobile ? 3 : isCompact ? 2 : 5;

  const localManagerRef = useRef<SandboxPoolManager | null>(null);
  if (!poolRuntime && !localManagerRef.current) {
    localManagerRef.current = new SandboxPoolManager(maxPool, {
      themeSnapshot,
      locale: sdk?.layout.getLocale() ?? context.locale ?? 'en',
      baseContext: context,
      platform,
      chromeTop: chromeTopPx,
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
    () => manager.getSlots(scope),
    () => manager.getSlots(scope),
  );

  // Iframe identities (slot key + src/version/sha) that have fired onLoad.
  // Keyed by iframe identity so a hot-reload remount re-gates its fade-in
  // instead of showing the fresh empty shell at full opacity.
  const [loadedFrames, setLoadedFrames] = useState<ReadonlySet<string>>(new Set());

  const slotSdksRef = useRef(new Map<string, RideModuleSdk>());
  const sdkRef = useRef<RideModuleSdk | undefined>(sdk);
  sdkRef.current = sdk;
  const themeRef = useRef(themeSnapshot);
  themeRef.current = themeSnapshot;
  const contextRef = useRef(context);
  contextRef.current = context;
  const onShortcutRef = useRef(onShortcut ?? poolRuntime?.onShortcut);
  onShortcutRef.current = onShortcut ?? poolRuntime?.onShortcut;

  // Remaining-inset push pipeline: raw shell insets (tracked from the
  // native ride:insets event) reduced by each iframe's geometry. Deduped
  // per slot so steady-state resizes and observer ticks stay silent.
  const rawInsetsRef = useRef<SystemInsets>(readShellRawInsets());
  const keyboardAnimatingRef = useRef(false);
  const iframeRefs = useRef(new Map<string, HTMLIFrameElement>());
  const resizeObserverRef = useRef<ResizeObserver | null>(null);
  const lastPushedInsetsRef = useRef(new Map<string, string>());
  const effectiveChromeTop = chromeTopPx ?? manager.getEnvironment().chromeTop;
  const chromeTopRef = useRef(effectiveChromeTop);
  chromeTopRef.current = effectiveChromeTop;

  const computeSlotRemaining = (key: string): SystemInsets | null => {
    const el = iframeRefs.current.get(key);
    if (!el || typeof window === 'undefined') return null;
    // Layout rect, never a transformed bounding rect: ViewLayer scales
    // the slot wrapper (0.985<->1) on every switch, and TierLayer /
    // PageTransition scale ancestors above the host box too — every
    // getBoundingClientRect() in this subtree follows those transforms,
    // which made remaining insets jump by the scale delta (measured
    // 13px height / 6.3px top guest shifts on device). Walk the
    // offsetParent chain instead: layout offsets ignore transforms at
    // every level, ancestor scroll offsets shift descendants back, and
    // fixed ancestors terminate the chain at their viewport position.
    // Zero-size boxes (jsdom) fall back to the bounding rect.
    const rect =
      el.offsetWidth > 0
        ? (() => {
            let top = 0;
            let left = 0;
            let node: HTMLElement | null = el;
            while (node) {
              top += node.offsetTop || 0;
              left += node.offsetLeft || 0;
              const parent: HTMLElement | null = node.offsetParent as HTMLElement | null;
              if (parent) {
                top -= parent.scrollTop || 0;
                left -= parent.scrollLeft || 0;
              }
              node = parent;
            }
            return {
              top,
              left,
              right: left + el.offsetWidth,
              bottom: top + el.offsetHeight,
            };
          })()
        : el.getBoundingClientRect();
    return computeRemainingInsets(rawInsetsRef.current, rect, window.innerWidth, window.innerHeight);
  };

  const pushSlotInsets = (slot: SandboxSlot): void => {
    const remaining = computeSlotRemaining(slot.key);
    if (!remaining || !slot.channel) return;
    slot.lastInsets = remaining;
    const fingerprint = JSON.stringify({
      remaining,
      chromeTop: chromeTopRef.current,
      keyboardAnimating: keyboardAnimatingRef.current,
    });
    if (lastPushedInsetsRef.current.get(slot.key) === fingerprint) return;
    lastPushedInsetsRef.current.set(slot.key, fingerprint);
    slot.channel.pushInsets(remaining, chromeTopRef.current, keyboardAnimatingRef.current);
  };

  const pushAllSlotInsets = (): void => {
    for (const slot of manager.getSlots(scope)) {
      pushSlotInsets(slot);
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
    const onResize = () => pushAllSlotInsets();
    window.addEventListener('ride:insets', onNativeInsets);
    window.addEventListener('resize', onResize);
    return () => {
      window.removeEventListener('ride:insets', onNativeInsets);
      window.removeEventListener('resize', onResize);
    };
    // pushAllSlotInsets reads refs + manager/scope only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manager, scope]);

  // Per-frame IME forwarding: native WindowInsetsAnimation pushes only
  // the host :root --keyboard-height (plus the animating marker), with no
  // ride:insets event until settle. Guests previously received keyboard
  // height only at settle, so their composer waited out the whole native
  // animation before moving. Observe the root style and forward each
  // frame reusing the last measured remaining insets (IME passes through
  // whole; every other edge is static during the animation), so no rect
  // measurement or React render happens per frame on either side.
  useEffect(() => {
    if (typeof window === 'undefined' || typeof MutationObserver === 'undefined') return undefined;
    const root = document.documentElement;
    const observer = new MutationObserver(() => {
      const ime = Number.parseFloat(root.style.getPropertyValue('--keyboard-height')) || 0;
      const animating = root.hasAttribute('data-keyboard-animating');
      if (ime === rawInsetsRef.current.ime && animating === keyboardAnimatingRef.current) return;
      keyboardAnimatingRef.current = animating;
      rawInsetsRef.current = { ...rawInsetsRef.current, ime };
      for (const slot of manager.getSlots(scope)) {
        if (!slot.channel || !slot.lastInsets) continue;
        const remaining = { ...slot.lastInsets, ime };
        slot.lastInsets = remaining;
        const fingerprint = JSON.stringify({
          remaining,
          chromeTop: chromeTopRef.current,
          keyboardAnimating: animating,
        });
        if (lastPushedInsetsRef.current.get(slot.key) === fingerprint) continue;
        lastPushedInsetsRef.current.set(slot.key, fingerprint);
        slot.channel.pushInsets(remaining, chromeTopRef.current, animating);
      }
    });
    observer.observe(root, {
      attributes: true,
      attributeFilter: ['style', 'data-keyboard-animating'],
    });
    return () => observer.disconnect();
  }, [manager, scope]);

  useEffect(() => {
    if (typeof ResizeObserver === 'undefined') return undefined;
    const observer = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const key = (entry.target as HTMLElement).dataset.rideSlotKey;
        if (!key) continue;
        const slot = manager.getSlots(scope).find((s) => s.key === key);
        if (slot) pushSlotInsets(slot);
      }
    });
    resizeObserverRef.current = observer;
    for (const el of iframeRefs.current.values()) {
      observer.observe(el);
    }
    return () => {
      observer.disconnect();
      resizeObserverRef.current = null;
    };
    // pushSlotInsets reads refs + manager/scope only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manager, scope]);

  // A slot hosted in a Sheet/drawer is measured while the slide animation
  // still has it off-viewport, and neither resize nor ResizeObserver fires
  // once it settles — re-sync on transition/animation end (capture, since
  // the animating ancestor is outside this subtree) at the settled rect.
  // Motion (JS/WAAPI) scale legs fire neither event, so scaling layers
  // dispatch ride:layout-rect-settled from onAnimationComplete instead.
  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    let raf = 0;
    const resyncAfterAnimation = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => pushAllSlotInsets());
    };
    document.addEventListener('transitionend', resyncAfterAnimation, true);
    document.addEventListener('animationend', resyncAfterAnimation, true);
    window.addEventListener('ride:layout-rect-settled', resyncAfterAnimation);
    return () => {
      document.removeEventListener('transitionend', resyncAfterAnimation, true);
      document.removeEventListener('animationend', resyncAfterAnimation, true);
      window.removeEventListener('ride:layout-rect-settled', resyncAfterAnimation);
      cancelAnimationFrame(raf);
    };
    // pushAllSlotInsets reads refs + manager/scope only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [manager, scope]);

  useEffect(() => {
    pushAllSlotInsets();
    // Breakpoint / active-module switches move the iframe box; recompute
    // once the new layout is committed. ResizeObserver covers the rest.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isCompact, mod, effectiveChromeTop]);

  const activeKey = mod ? `${scope}:${mod.bundle}/${mod.module}` : null;
  if (mod && activeKey) {
    const resolvedSdk =
      sdk ??
      poolRuntime?.createSdkForModule(
        mod.module,
        mod.ui.capabilities,
        mod.bundle,
        mod.ui.shared_context_topics,
        subPath,
        resolvedRouteParams,
        scope,
      );
    if (resolvedSdk) {
      slotSdksRef.current.set(activeKey, resolvedSdk);
    }
  }

  useEffect(() => {
    manager.setMaxSize(maxPool);
  }, [manager, maxPool]);

  useEffect(() => {
    if (!poolRuntime) {
      manager.syncEnvironment({
        themeSnapshot,
        locale: sdk?.layout.getLocale() ?? context.locale ?? 'en',
        baseContext: context,
        platform,
      });
    }
  }, [poolRuntime, manager, themeSnapshot, context, sdk, platform]);

  useEffect(() => {
    if (!mod || !activeKey) return;
    manager.activate({
      key: activeKey,
      scope,
      mod,
      subPath,
      routeParams: resolvedRouteParams,
    });
  }, [manager, activeKey, scope, mod, subPath, resolvedRouteParams]);

  const resolveSlotSdk = (slot: SandboxSlot): RideModuleSdk =>
    slotSdksRef.current.get(slot.key) ??
    poolRuntime?.createSdkForModule(
      slot.mod.module,
      slot.mod.ui.capabilities,
      slot.mod.bundle,
      slot.mod.ui.shared_context_topics,
      slot.subPath,
      slot.routeParams,
      slot.scope,
    ) ??
    sdkRef.current ??
    createHostModuleSdk({
      bundleId: slot.mod.bundle,
      moduleId: slot.mod.module,
      scope: slot.scope,
      capabilities: slot.mod.ui.capabilities,
      sharedContextTopics: slot.mod.ui.shared_context_topics,
      topicBroker: manager.topicBroker,
      getContext: async () => manager.buildSlotContext(slot),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => themeRef.current,
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: () => {},
      platform,
      locale: manager.getEnvironment().locale ?? 'en',
    });

  const handleRpc = async (
    slot: SandboxSlot,
    req: SandboxRpcRequest,
  ): Promise<unknown> => {
    const currentSdk = resolveSlotSdk(slot);

    switch (req.kind) {
      case 'ext:http': {
        const rawPayload = req.payload as Parameters<RideModuleSdk['ext']['http']>[0];
        const resolvedModule =
          !rawPayload.module || rawPayload.module === 'self'
            ? slot.mod.module
            : rawPayload.module;
        return await currentSdk.ext.http({
          ...rawPayload,
          module: resolvedModule,
        });
      }
      case 'module:rpc': {
        const rawPayload = req.payload as Parameters<RideModuleSdk['rpc']['call']>[0];
        const resolvedModule =
          !rawPayload.module || rawPayload.module === 'self'
            ? slot.mod.module
            : rawPayload.module;
        return await currentSdk.rpc.call({
          ...rawPayload,
          module: resolvedModule,
        });
      }
      case 'slots:list': {
        const p = req.payload as { slotId: string };
        return (await currentSdk.slots?.list(p.slotId)) ?? [];
      }
      case 'slots:open': {
        const p = req.payload as Parameters<NonNullable<RideModuleSdk['slots']>['open']>[0];
        await currentSdk.slots?.open(p);
        return null;
      }
      case 'slots:close': {
        const p = (req.payload ?? {}) as { slotId?: string };
        await currentSdk.slots?.close(p.slotId);
        return null;
      }
      case 'media:uploadPath': {
        const p = req.payload as { scope: string; path: string; bundle?: string; module?: string };
        if (!currentSdk.media?.uploadPath) {
          throw new Error('media.uploadPath unavailable');
        }
        return await currentSdk.media.uploadPath(p.scope, p.path, {
          bundle: p.bundle,
          module: p.module,
        });
      }
      case 'media:size': {
        const p = req.payload as { scope: string; path: string; bundle?: string; module?: string };
        return (
          (await currentSdk.media?.size(p.scope, p.path, {
            bundle: p.bundle,
            module: p.module,
          })) ?? null
        );
      }
      case 'media:streamInfo':
        return (await currentSdk.media?.streamInfo()) ?? null;
      case 'storage:get': {
        const p = req.payload as { key: string };
        return await currentSdk.storage.get(p.key);
      }
      case 'storage:set': {
        const p = req.payload as { key: string; value: unknown };
        await currentSdk.storage.set(p.key, p.value);
        return null;
      }
      case 'storage:remove': {
        const p = req.payload as { key: string };
        await currentSdk.storage.remove(p.key);
        return null;
      }
      case 'storage:keys':
        return await currentSdk.storage.keys();
      case 'topics:get': {
        const p = req.payload as { topic: string };
        return await currentSdk.topics.get(p.topic);
      }
      case 'topics:publish': {
        const p = req.payload as { topic: string; value: unknown };
        await currentSdk.topics.publish(p.topic, p.value);
        return null;
      }
      case 'context:get': {
        const base = await currentSdk.context.get();
        return {
          ...base,
          moduleIdentity: { bundle: slot.mod.bundle, module: slot.mod.module },
          routePath: slot.subPath,
          routeParams: slot.routeParams,
          scope: slot.scope,
        } satisfies RideModuleContext;
      }
      case 'ui:toast': {
        const p = req.payload as {
          message: string;
          severity?: 'info' | 'success' | 'warning' | 'error';
        };
        currentSdk.ui.toast(p.message, p.severity);
        return null;
      }
      case 'ui:copyText': {
        const p = req.payload as { text: string };
        await currentSdk.ui.copyText(p.text);
        return null;
      }
      case 'ui:openUrl': {
        const p = req.payload as { url: string };
        await currentSdk.ui.openUrl(p.url);
        return null;
      }
      case 'ui:pickFiles':
        return await currentSdk.ui.pickFiles(
          req.payload as Parameters<RideModuleSdk['ui']['pickFiles']>[0],
        );
      case 'ui:previewImage': {
        const p = req.payload as { src: string; alt?: string };
        if (currentSdk.ui.previewImage) {
          await currentSdk.ui.previewImage(p.src, p.alt);
        } else {
          poolRuntime?.onPreviewImage?.(p.src, p.alt);
        }
        return null;
      }
      case 'navigation:navigateApp': {
        const p = req.payload as { targetRoute: string };
        await currentSdk.navigation.navigateApp(p.targetRoute);
        return null;
      }
      case 'navigation:navigateModule': {
        const p = req.payload as {
          bundle: string;
          module: string;
          path?: string;
          params?: Record<string, unknown>;
        };
        await currentSdk.navigation.navigateModule(p.bundle, p.module, p.path, p.params);
        return null;
      }
      case 'navigation:goBack':
        await currentSdk.navigation.goBack();
        return null;
      case 'layout:setTopBar': {
        // Host-side contract: only the main-scope slot may drive the shell
        // top bar; settings/slot embeddings must never overwrite it.
        if (slot.scope !== 'main') {
          return null;
        }
        const p = req.payload as { decl?: Parameters<NonNullable<RideModuleSdk['layout']['topBar']>['setTopBar']>[0] };
        currentSdk.layout.topBar?.setTopBar(p.decl ?? null);
        return null;
      }
      default:
        throw new Error(`Unsupported sandbox RPC: ${req.kind}`);
    }
  };

  if (slots.length === 0 && !mod) {
    return null;
  }

  return (
    <div
      data-testid={`l2-sandbox-host-${scope}`}
      className={cn(
        'relative flex min-h-0 min-w-0 flex-1 overflow-hidden bg-transparent',
        scope !== 'main' && scope !== 'settings' && 'rounded-2xl',
        className,
      )}
    >
      {slots.map((slot) => {
        const visible = slot.key === activeKey;
        const frameKey = `${slot.key}:${slot.src}:${slot.mod.version}:${slot.mod.ui_sha256 ?? ''}`;
        const loaded = loadedFrames.has(frameKey);
        return (
          <ViewLayer
            key={slot.key}
            active={visible}
            shown={visible && loaded}
            testId={`l2-sandbox-slot-${slot.mod.module}`}
            className={scope !== 'main' && scope !== 'settings' ? 'rounded-2xl' : undefined}
          >
            <iframe
            key={frameKey}
            ref={(el) => {
              if (el) {
                el.dataset.rideSlotKey = slot.key;
                iframeRefs.current.set(slot.key, el);
                resizeObserverRef.current?.observe(el);
              } else {
                iframeRefs.current.delete(slot.key);
              }
            }}
            data-testid={`l2-sandbox-iframe-${slot.mod.module}`}
            title={slot.mod.module}
            src={slot.src}
            sandbox="allow-scripts"
            onLoad={(event) => {
              setLoadedFrames((prev) => {
                if (prev.has(frameKey)) return prev;
                const next = new Set(prev);
                next.add(frameKey);
                return next;
              });
              if (slot.channel) {
                // Iframe reload: the previous guest is gone, so its top-bar
                // declaration must not outlive it.
                manager.notifySlotDisposed(slot);
              }
              slot.channel?.dispose();
              const initialRemaining = computeSlotRemaining(slot.key);
              slot.channel = attachSandboxChannel({
                iframe: event.currentTarget,
                bundle: slot.mod.bundle,
                module: slot.mod.module,
                capabilities: slot.mod.ui.capabilities,
                sharedContextTopics: slot.mod.ui.shared_context_topics,
                entryRelPath: slot.entryRelPath,
                entryUrl: slot.entryUrl,
                themeSnapshot: themeRef.current,
                context: manager.buildSlotContext(slot),
                platform,
                locale:
                  sdkRef.current?.layout.getLocale() ??
                  manager.getEnvironment().locale ??
                  'en',
                nativeVibrancy:
                  themeRef.current.nativeVibrancy ??
                  manager.getEnvironment().baseContext.nativeVibrancy,
                glassTier:
                  themeRef.current.glassTier ??
                  manager.getEnvironment().baseContext.glassTier,
                subPath: slot.subPath,
                insets: initialRemaining ?? undefined,
                chromeTop: chromeTopRef.current,
                keyboardAnimating: keyboardAnimatingRef.current,
                topicBroker: manager.topicBroker,
                onStreamSubscribe: async (req, onEvent) => {
                  const slotSdk = resolveSlotSdk(slot);
                  if (slotSdk.stream) {
                    return slotSdk.stream.subscribe(req, onEvent);
                  }
                  const targetBundle = req.bundle || slot.mod.bundle;
                  const targetModule =
                    !req.module || req.module === 'self' ? slot.mod.module : req.module;
                  const subFn =
                    poolRuntime?.moduleStreamSubscribe ??
                    (isTauriEnvironment() ? hostApi.moduleStreamSubscribe : undefined);
                  const unsubFn =
                    poolRuntime?.moduleStreamUnsubscribe ??
                    (isTauriEnvironment() ? hostApi.moduleStreamUnsubscribe : undefined);
                  if (!subFn) {
                    return () => {};
                  }
                  const streamId = await subFn(
                    slot.mod.bundle,
                    slot.mod.module,
                    targetBundle,
                    targetModule,
                    req.channel,
                    onEvent,
                    req.filter,
                  );
                  return () => {
                    void unsubFn?.(streamId).catch(() => {});
                  };
                },
                onShortcut: (shortcut) => {
                  if (onShortcutRef.current) {
                    onShortcutRef.current(shortcut);
                  } else {
                    dispatchWindowShortcut(shortcut);
                  }
                },
                onRequest: (req) => handleRpc(slot, req),
              });
              if (initialRemaining) {
                slot.lastInsets = initialRemaining;
                lastPushedInsetsRef.current.set(
                  slot.key,
                  JSON.stringify({
                    remaining: initialRemaining,
                    chromeTop: chromeTopRef.current,
                    keyboardAnimating: keyboardAnimatingRef.current,
                  }),
                );
              }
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
