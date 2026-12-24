import {
  normalizeSystemInsets,
  type NavigationStateSnapshot,
  type PlatformName,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxInitPayload,
  type SandboxRpcRequest,
  type SandboxRpcResponse,
  type SharedStateMap,
  type SystemInsets,
} from '@ride/sdk';

export interface SandboxChannelHandle {
  pushTheme: (snapshot: RideThemeSnapshot) => void;
  pushContext: (context: RideModuleContext) => void;
  pushSubPath: (subPath: string) => void;
  pushInsets: (
    insets: SystemInsets,
    keyboardAnimating?: boolean,
    windowChromeTop?: number,
  ) => void;
  pushNavigationState: (state: NavigationStateSnapshot) => void;
  pushSharedState: (state: SharedStateMap, changedKeys: string[]) => void;
  dispose: () => void;
}

export function formatSandboxError(err: unknown): string {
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

/**
 * Host-side cross-origin iframe MessageChannel helper for shell UI coordination
 * (theme, safe-area insets, navigation, shared UI preferences).
 */
export function attachSandboxChannel(opts: {
  iframe: HTMLIFrameElement;
  id: string;
  storageKey: string;
  themeSnapshot: RideThemeSnapshot;
  context: RideModuleContext;
  platform: PlatformName;
  subPath?: string;
  navigationState?: NavigationStateSnapshot;
  sharedState?: SharedStateMap;
  insets?: SystemInsets;
  windowChromeTop?: number;
  keyboardAnimating?: boolean;
  onRequest: (req: SandboxRpcRequest) => Promise<unknown>;
}): SandboxChannelHandle {
  const channel = new MessageChannel();

  channel.port1.onmessage = async (event: MessageEvent) => {
    const data = event.data as SandboxRpcRequest | undefined;
    if (!data || !('id' in data) || typeof data.id !== 'number') return;
    try {
      const result = await opts.onRequest(data);
      channel.port1.postMessage({ id: data.id, ok: true, result } satisfies SandboxRpcResponse);
    } catch (err) {
      channel.port1.postMessage({
        id: data.id,
        ok: false,
        error: formatSandboxError(err),
      } satisfies SandboxRpcResponse);
    }
  };

  const initPayload: SandboxInitPayload = {
    type: 'ride:init',
    id: opts.id,
    storageKey: opts.storageKey,
    themeSnapshot: {
      mode: opts.themeSnapshot.mode,
      nativeVibrancy: opts.themeSnapshot.nativeVibrancy,
      glassTier: opts.themeSnapshot.glassTier,
    },
    context: opts.context,
    platform: opts.platform,
    subPath: opts.subPath ?? '/',
    navigationState: opts.navigationState,
    sharedState: opts.sharedState,
    insets: opts.insets ? normalizeSystemInsets(opts.insets) : undefined,
    windowChromeTop: opts.windowChromeTop,
    keyboardAnimating: opts.keyboardAnimating ?? false,
  };

  opts.iframe.contentWindow?.postMessage(initPayload, '*', [channel.port2]);

  return {
    pushTheme(snapshot) {
      channel.port1.postMessage({
        type: 'ride:theme',
        snapshot: {
          mode: snapshot.mode,
          nativeVibrancy: snapshot.nativeVibrancy,
          glassTier: snapshot.glassTier,
        },
      });
    },
    pushContext(context) {
      channel.port1.postMessage({ type: 'ride:context', context });
    },
    pushSubPath(subPath) {
      channel.port1.postMessage({ type: 'ride:subpath', subPath });
    },
    pushInsets(insets, keyboardAnimating, windowChromeTop) {
      channel.port1.postMessage({
        type: 'ride:insets',
        insets: normalizeSystemInsets(insets),
        keyboardAnimating,
        windowChromeTop,
      });
    },
    pushNavigationState(state) {
      channel.port1.postMessage({ type: 'ride:nav-state', state });
    },
    pushSharedState(state, changedKeys) {
      channel.port1.postMessage({ type: 'ride:state', state, changedKeys });
    },
    dispose() {
      try {
        channel.port1.postMessage({ type: 'ride:dispose' });
      } catch {
        // ignore if port already closed
      }
      channel.port1.close();
    },
  };
}
