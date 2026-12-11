import { useEffect, useRef, useSyncExternalStore } from 'react';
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
  onShortcut,
}: L2SandboxHostProps) {
  const resolvedRouteParams = routeParams ?? context.routeParams ?? {};
  const poolRuntime = useSandboxPool();
  const platform = sdk?.layout.getPlatform() ?? detectPlatform();
  const isMobile = platform === 'ios' || platform === 'android';
  const maxPool = isMobile ? 1 : isCompact ? 2 : 5;

  const localManagerRef = useRef<SandboxPoolManager | null>(null);
  if (!poolRuntime && !localManagerRef.current) {
    localManagerRef.current = new SandboxPoolManager(maxPool, {
      themeSnapshot,
      locale: sdk?.layout.getLocale() ?? context.locale ?? 'en',
      baseContext: context,
      platform,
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
  const iframeRefs = useRef(new Map<string, HTMLIFrameElement>());
  const resizeObserverRef = useRef<ResizeObserver | null>(null);
  const lastPushedInsetsRef = useRef(new Map<string, string>());

  const computeSlotRemaining = (key: string): SystemInsets | null => {
    const el = iframeRefs.current.get(key);
    if (!el || typeof window === 'undefined') return null;
    return computeRemainingInsets(
      rawInsetsRef.current,
      el.getBoundingClientRect(),
      window.innerWidth,
      window.innerHeight,
    );
  };

  const pushSlotInsets = (slot: SandboxSlot): void => {
    const remaining = computeSlotRemaining(slot.key);
    if (!remaining || !slot.channel) return;
    const fingerprint = JSON.stringify(remaining);
    if (lastPushedInsetsRef.current.get(slot.key) === fingerprint) return;
    lastPushedInsetsRef.current.set(slot.key, fingerprint);
    slot.channel.pushInsets(remaining);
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
  useEffect(() => {
    if (typeof document === 'undefined') return undefined;
    let raf = 0;
    const resyncAfterAnimation = () => {
      cancelAnimationFrame(raf);
      raf = requestAnimationFrame(() => pushAllSlotInsets());
    };
    document.addEventListener('transitionend', resyncAfterAnimation, true);
    document.addEventListener('animationend', resyncAfterAnimation, true);
    return () => {
      document.removeEventListener('transitionend', resyncAfterAnimation, true);
      document.removeEventListener('animationend', resyncAfterAnimation, true);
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
  }, [isCompact, mod]);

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
    ) ??
    sdkRef.current ??
    createHostModuleSdk({
      bundleId: slot.mod.bundle,
      moduleId: slot.mod.module,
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
        'relative flex min-h-0 flex-1 overflow-hidden bg-transparent',
        scope !== 'main' && 'rounded-2xl',
        !mod && 'hidden',
        className,
      )}
    >
      {slots.map((slot) => {
        const visible = slot.key === activeKey;
        return (
          <iframe
            key={`${slot.key}:${slot.src}:${slot.mod.version}:${slot.mod.ui_sha256 ?? ''}`}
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
                lastPushedInsetsRef.current.set(
                  slot.key,
                  JSON.stringify(initialRemaining),
                );
              }
            }}
            className="h-full min-h-0 w-full flex-1 border-0 bg-transparent"
            style={{
              display: visible ? 'block' : 'none',
              backgroundColor: 'transparent',
            }}
          />
        );
      })}
    </div>
  );
}
