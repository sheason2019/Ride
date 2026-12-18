import type {
  GlassTier,
  ModuleStreamEvent,
  NavigationStateSnapshot,
  PlatformName,
  PreferencesSnapshot,
  RideModuleContext,
  RideThemeSnapshot,
  SandboxShortcutEvent,
  SystemInsets,
} from './types';
import { normalizeSystemInsets } from './insets';
import {
  extractTopicName,
  isCapabilityAllowed,
  parseModuleTarget,
  requiredCapability,
  type CapabilityCaller,
  type SandboxInitPayload,
  type SandboxRpcRequest,
  type SandboxRpcResponse,
  type TopicBroker,
} from './sandbox';

export interface SandboxChannelHandle {
  pushTheme: (snapshot: RideThemeSnapshot) => void;
  pushContext: (context: RideModuleContext) => void;
  pushLocale: (locale: string) => void;
  pushSubPath: (subPath: string) => void;
  pushTopic: (topic: string, value: unknown) => void;
  pushInsets: (insets: SystemInsets, chromeTop?: number, keyboardAnimating?: boolean) => void;
  pushNavigationState: (state: NavigationStateSnapshot) => void;
  pushPreferences: (prefs: PreferencesSnapshot) => void;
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
  sharedContextTopics?: string[];
  entryRelPath?: string;
  entryUrl?: string;
  themeSnapshot: RideThemeSnapshot;
  context: RideModuleContext;
  platform: PlatformName;
  locale: string;
  nativeVibrancy?: boolean;
  glassTier?: GlassTier;
  subPath?: string;
  navigationState?: NavigationStateSnapshot;
  preferences?: PreferencesSnapshot;
  insets?: SystemInsets;
  chromeTop?: number;
  keyboardAnimating?: boolean;
  topicBroker?: TopicBroker;
  onStreamSubscribe?: (
    req: {
      target?: string;
      channel: string;
      filter?: unknown;
    },
    onEvent: (event: ModuleStreamEvent) => void,
  ) => Promise<() => void>;
  onShortcut?: (shortcut: SandboxShortcutEvent) => void;
  onRequest: (req: SandboxRpcRequest) => Promise<unknown>;
}): SandboxChannelHandle {
  const channel = new MessageChannel();
  // sharedContextTopics is the manifest's declaration of which topics are
  // shared with this module, so reading them needs no separate duplicate
  // topic:read declaration.
  const capabilities = [
    ...new Set([
      ...opts.capabilities,
      ...(opts.sharedContextTopics ?? []).map((topic) => `topic:read:${topic}`),
    ]),
  ];
  const allowed = new Set(capabilities);
  const caller: CapabilityCaller = {
    id: opts.id,
    sharedContextTopics: opts.sharedContextTopics,
  };
  const topicUnsubs = new Map<string, () => void>();
  const streamUnsubs = new Map<string, () => void>();

  channel.port1.onmessage = async (event: MessageEvent) => {
    const data = event.data as
      | SandboxRpcRequest
      | { type: 'ride:shortcut'; shortcut?: SandboxShortcutEvent }
      | undefined;
    if (!data) return;

    if ('type' in data && data.type === 'ride:shortcut' && data.shortcut) {
      opts.onShortcut?.(data.shortcut);
      return;
    }

    if (!('id' in data) || typeof data.id !== 'number') return;
    const req = data as SandboxRpcRequest;

    if (!isCapabilityAllowed(allowed, req.kind, req.payload, caller)) {
      const missing = requiredCapability(req.kind, req.payload, caller) ?? req.kind;
      channel.port1.postMessage({
        id: req.id,
        ok: false,
        error: `capability denied (${missing}) for module ${opts.id}`,
      } satisfies SandboxRpcResponse);
      return;
    }

    if (opts.topicBroker) {
      if (req.kind === 'topics:get') {
        const topic = extractTopicName(req.payload);
        channel.port1.postMessage({
          id: req.id,
          ok: true,
          result: opts.topicBroker.get(topic),
        } satisfies SandboxRpcResponse);
        return;
      }
      if (req.kind === 'topics:publish') {
        const topic = extractTopicName(req.payload);
        const value =
          typeof req.payload === 'object' && req.payload !== null
            ? (req.payload as { value?: unknown }).value
            : undefined;
        opts.topicBroker.publish(topic, value);
        channel.port1.postMessage({
          id: req.id,
          ok: true,
          result: null,
        } satisfies SandboxRpcResponse);
        return;
      }
      if (req.kind === 'topics:subscribe') {
        const topic = extractTopicName(req.payload);
        if (!topicUnsubs.has(topic)) {
          const unsub = opts.topicBroker.subscribe(topic, (t, val) => {
            channel.port1.postMessage({ type: 'ride:topic', topic: t, value: val });
          });
          topicUnsubs.set(topic, unsub);
        }
        channel.port1.postMessage({
          id: req.id,
          ok: true,
          result: null,
        } satisfies SandboxRpcResponse);
        return;
      }
      if (req.kind === 'topics:unsubscribe') {
        const topic = extractTopicName(req.payload);
        topicUnsubs.get(topic)?.();
        topicUnsubs.delete(topic);
        channel.port1.postMessage({
          id: req.id,
          ok: true,
          result: null,
        } satisfies SandboxRpcResponse);
        return;
      }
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
    sharedContextTopics: opts.sharedContextTopics,
    entryRelPath: opts.entryRelPath,
    entryUrl: opts.entryUrl,
    themeSnapshot: opts.themeSnapshot,
    context: opts.context,
    platform: opts.platform,
    locale: opts.locale,
    nativeVibrancy: opts.nativeVibrancy ?? opts.context.nativeVibrancy,
    glassTier: opts.glassTier ?? opts.themeSnapshot.glassTier ?? opts.context.glassTier,
    subPath: opts.subPath ?? '/',
    navigationState: opts.navigationState,
    preferences: opts.preferences,
    insets: opts.insets ? normalizeSystemInsets(opts.insets) : undefined,
    chromeTop: opts.chromeTop,
    keyboardAnimating: opts.keyboardAnimating ?? false,
  };

  opts.iframe.contentWindow?.postMessage(initPayload, '*', [channel.port2]);

  return {
    pushTheme(snapshot) {
      channel.port1.postMessage({ type: 'ride:theme', snapshot });
    },
    pushContext(context) {
      channel.port1.postMessage({ type: 'ride:context', context });
    },
    pushLocale(locale) {
      channel.port1.postMessage({ type: 'ride:locale', locale });
    },
    pushSubPath(subPath) {
      channel.port1.postMessage({ type: 'ride:subpath', subPath });
    },
    pushTopic(topic, value) {
      channel.port1.postMessage({ type: 'ride:topic', topic, value });
    },
    pushInsets(insets, chromeTop, keyboardAnimating) {
      channel.port1.postMessage({ type: 'ride:insets', insets: normalizeSystemInsets(insets), chromeTop, keyboardAnimating });
    },
    pushNavigationState(state) {
      channel.port1.postMessage({ type: 'ride:nav-state', state });
    },
    pushPreferences(prefs) {
      channel.port1.postMessage({ type: 'ride:preferences', prefs });
    },
    dispose() {
      for (const unsub of topicUnsubs.values()) {
        unsub();
      }
      topicUnsubs.clear();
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
