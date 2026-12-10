import { useEffect, useRef, useSyncExternalStore } from 'react';
import {
  attachSandboxChannel,
  createHostModuleSdk,
  detectPlatform,
  hostApi,
  isTauriEnvironment,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
  type SandboxShortcutEvent,
  type SyncedUiModule,
} from '@ride/sdk';
import { cn } from '@ride/ui';
import {
  dispatchWindowShortcut,
  SandboxPoolManager,
  useSandboxPool,
  withEmbeddedInsets,
  type SandboxSlot,
} from './SandboxPoolManager';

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
      themeSnapshot: withEmbeddedInsets(themeSnapshot),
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
  const themeRef = useRef(withEmbeddedInsets(themeSnapshot));
  themeRef.current = withEmbeddedInsets(themeSnapshot);
  const contextRef = useRef(context);
  contextRef.current = context;
  const onShortcutRef = useRef(onShortcut ?? poolRuntime?.onShortcut);
  onShortcutRef.current = onShortcut ?? poolRuntime?.onShortcut;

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
        themeSnapshot: withEmbeddedInsets(themeSnapshot),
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
        scope !== 'main' && 'rounded-2xl border border-border/70',
        !mod && 'hidden',
        className,
      )}
    >
      {slots.map((slot) => {
        const visible = slot.key === activeKey;
        return (
          <iframe
            key={`${slot.key}:${slot.src}:${slot.mod.version}:${slot.mod.ui_sha256 ?? ''}`}
            data-testid={`l2-sandbox-iframe-${slot.mod.module}`}
            title={slot.mod.module}
            src={slot.src}
            sandbox="allow-scripts"
            onLoad={(event) => {
              slot.channel?.dispose();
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
                subPath: slot.subPath,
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
