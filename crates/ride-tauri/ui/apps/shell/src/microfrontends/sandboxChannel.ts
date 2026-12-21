import {
  isCapabilityAllowed,
  normalizeSystemInsets,
  parseModuleTarget,
  requiredCapability,
  type CapabilityCaller,
  type ModuleStreamEvent,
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

function sanitizeTargetPayload(
  payload: unknown,
  caller: CapabilityCaller,
): Record<string, unknown> {
  const base =
    typeof payload === 'object' && payload !== null
      ? { ...(payload as Record<string, unknown>) }
      : {};
  delete base.caller;
  const target = parseModuleTarget(base, caller);
  base.target = target.target;
  return base;
}

/**
 * Host-side L2 sandbox iframe MessageChannel handshake helper.
 * Transfers `port2` once on iframe load and enforces capability allowlists.
 */
export function attachSandboxChannel(opts: {
  iframe: HTMLIFrameElement;
  id: string;
  storageKey: string;
  capabilities: string[];
  themeSnapshot: RideThemeSnapshot;
  context: RideModuleContext;
  platform: PlatformName;
  subPath?: string;
  navigationState?: NavigationStateSnapshot;
  sharedState?: SharedStateMap;
  insets?: SystemInsets;
  windowChromeTop?: number;
  keyboardAnimating?: boolean;
  onStreamSubscribe?: (
    req: {
      target?: string;
      channel: string;
      filter?: unknown;
    },
    onEvent: (event: ModuleStreamEvent) => void,
  ) => Promise<() => void>;
  onRequest: (req: SandboxRpcRequest) => Promise<unknown>;
}): SandboxChannelHandle {
  const channel = new MessageChannel();
  const capabilities = [...new Set(opts.capabilities)];
  const allowed = new Set(capabilities);
  const caller: CapabilityCaller = { id: opts.id };
  const streamUnsubs = new Map<string, () => void>();

  channel.port1.onmessage = async (event: MessageEvent) => {
    const data = event.data as SandboxRpcRequest | undefined;
    if (!data || !('id' in data) || typeof data.id !== 'number') return;
    const req = data;

    if (!isCapabilityAllowed(allowed, req.kind, req.payload, caller)) {
      const missing = requiredCapability(req.kind, req.payload, caller) ?? req.kind;
      channel.port1.postMessage({
        id: req.id,
        ok: false,
        error: `capability denied (${missing}) for module ${opts.id}`,
      } satisfies SandboxRpcResponse);
      return;
    }

    if (req.kind === 'module:streamSubscribe' && opts.onStreamSubscribe) {
      const sanitized = sanitizeTargetPayload(req.payload, caller) as {
        target?: string;
        channel?: string;
        filter?: unknown;
        localId?: string;
      };
      const localId = sanitized.localId || `stream-${req.id}`;
      try {
        const unsub = await opts.onStreamSubscribe(
          {
            target: sanitized.target,
            channel: String(sanitized.channel ?? ''),
            filter: sanitized.filter,
          },
          (ev) => {
            channel.port1.postMessage({ type: 'ride:stream', streamId: localId, event: ev });
          },
        );
        streamUnsubs.set(localId, unsub);
        channel.port1.postMessage({
          id: req.id,
          ok: true,
          result: localId,
        } satisfies SandboxRpcResponse);
      } catch (err) {
        channel.port1.postMessage({
          id: req.id,
          ok: false,
          error: formatSandboxError(err),
        } satisfies SandboxRpcResponse);
      }
      return;
    }

    if (req.kind === 'module:streamUnsubscribe' && opts.onStreamSubscribe) {
      const p = (req.payload ?? {}) as { localId?: string; streamId?: string };
      const id = p.localId || p.streamId || '';
      const unsub = streamUnsubs.get(id);
      if (unsub) {
        streamUnsubs.delete(id);
        unsub();
      }
      channel.port1.postMessage({
        id: req.id,
        ok: true,
        result: null,
      } satisfies SandboxRpcResponse);
      return;
    }

    const sanitizedReq =
      req.kind === 'ext:http' || req.kind === 'module:rpc'
        ? { ...req, payload: sanitizeTargetPayload(req.payload, caller) }
        : req;

    try {
      const result = await opts.onRequest(sanitizedReq);
      channel.port1.postMessage({ id: req.id, ok: true, result } satisfies SandboxRpcResponse);
    } catch (err) {
      channel.port1.postMessage({
        id: req.id,
        ok: false,
        error: formatSandboxError(err),
      } satisfies SandboxRpcResponse);
    }
  };

  const initPayload: SandboxInitPayload = {
    type: 'ride:init',
    id: opts.id,
    storageKey: opts.storageKey,
    capabilities,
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
      for (const unsub of streamUnsubs.values()) {
        unsub();
      }
      streamUnsubs.clear();
      try {
        channel.port1.postMessage({ type: 'ride:dispose' });
      } catch {
        // ignore if port already closed
      }
      channel.port1.close();
    },
  };
}
