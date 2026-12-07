import { useEffect, useRef, useState } from 'react';
import {
  attachSandboxChannel,
  SandboxLruPool,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
  type SyncedUiModule,
} from '@ride/sdk';
import { resolveModuleEntryUrl } from './L1ModuleHost';

export interface L2SandboxHostProps {
  mod: SyncedUiModule;
  sdk: RideModuleSdk;
  context: RideModuleContext;
  themeSnapshot: RideThemeSnapshot;
  isCompact: boolean;
  subPath?: string;
}

interface SandboxSlot {
  key: string;
  mod: SyncedUiModule;
  src: string;
  subPath: string;
  channel: ReturnType<typeof attachSandboxChannel> | null;
}

function withEmbeddedInsets(snapshot: RideThemeSnapshot): RideThemeSnapshot {
  return {
    mode: snapshot.mode,
    tokens: {
      '--inset-top': '0px',
      '--inset-right': '0px',
      '--inset-bottom': '0px',
      '--inset-left': '0px',
      '--keyboard-height': '0px',
      ...snapshot.tokens,
    },
  };
}

export function L2SandboxHost({
  mod,
  sdk,
  context,
  themeSnapshot,
  isCompact,
  subPath = '/',
}: L2SandboxHostProps) {
  const platform = sdk.layout.getPlatform();
  const isMobile = platform === 'ios' || platform === 'android';
  const maxPool = isMobile ? 1 : isCompact ? 2 : 5;
  const poolRef = useRef<SandboxLruPool<SandboxSlot> | null>(null);
  if (!poolRef.current) {
    poolRef.current = new SandboxLruPool<SandboxSlot>(maxPool, (evicted) => {
      evicted.value.channel?.dispose();
    });
  }
  const pool = poolRef.current;

  const [slots, setSlots] = useState<SandboxSlot[]>([]);
  const sdkRef = useRef(sdk);
  sdkRef.current = sdk;
  const themeRef = useRef(withEmbeddedInsets(themeSnapshot));
  themeRef.current = withEmbeddedInsets(themeSnapshot);
  const contextRef = useRef(context);
  contextRef.current = context;

  const activeKey = `${mod.bundle}/${mod.module}`;

  useEffect(() => {
    const evicted = pool.setMaxSize(maxPool);
    if (evicted.length > 0) {
      setSlots(pool.keys().map((k) => pool.get(k)!.value));
    }
  }, [pool, maxPool]);

  useEffect(() => {
    const existing = pool.get(activeKey);
    const src = resolveModuleEntryUrl(mod);
    if (existing && existing.value.src === src) {
      pool.updateSubPath(activeKey, subPath);
      setSlots(pool.keys().map((k) => pool.get(k)!.value));
      return;
    }
    pool.put(
      activeKey,
      {
        key: activeKey,
        mod,
        src,
        subPath,
        channel: null,
      },
      subPath,
    );
    setSlots(pool.keys().map((k) => pool.get(k)!.value));
  }, [activeKey, mod, subPath, pool]);

  useEffect(() => {
    const nextSnapshot = withEmbeddedInsets(themeSnapshot);
    for (const slot of slots) {
      slot.channel?.pushTheme(nextSnapshot);
    }
  }, [themeSnapshot, slots]);

  useEffect(() => {
    for (const slot of slots) {
      slot.channel?.pushContext(context);
    }
  }, [context, slots]);

  useEffect(() => {
    return () => {
      pool.clear();
    };
  }, [pool]);

  const handleRpc = async (req: SandboxRpcRequest): Promise<unknown> => {
    const currentSdk = sdkRef.current;
    switch (req.kind) {
      case 'ext:http':
        return await currentSdk.ext.http(
          req.payload as Parameters<RideModuleSdk['ext']['http']>[0],
        );
      case 'context:get':
        return await currentSdk.context.get();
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
      case 'navigation:navigateApp': {
        const p = req.payload as { targetRoute: string };
        await currentSdk.navigation.navigateApp(p.targetRoute);
        return null;
      }
      case 'navigation:goBack':
        await currentSdk.navigation.goBack();
        return null;
      default:
        throw new Error(`Unsupported sandbox RPC: ${req.kind}`);
    }
  };

  return (
    <div className="relative flex min-h-80 flex-1 overflow-hidden rounded-2xl border border-border/70">
      {slots.map((slot) => {
        const visible = slot.key === activeKey;
        return (
          <iframe
            key={`${slot.key}:${slot.src}`}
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
                themeSnapshot: themeRef.current,
                context: contextRef.current,
                platform: sdkRef.current.layout.getPlatform(),
                locale: sdkRef.current.layout.getLocale(),
                subPath: slot.subPath,
                onRequest: handleRpc,
              });
            }}
            className="h-full min-h-80 w-full border-0 bg-background"
            style={{ display: visible ? 'block' : 'none' }}
          />
        );
      })}
    </div>
  );
}
