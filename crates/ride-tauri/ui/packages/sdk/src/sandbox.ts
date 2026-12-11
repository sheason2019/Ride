import type {
  GlassTier,
  MediaProxyInfo,
  ModuleStreamEvent,
  PickedFileMeta,
  PlatformName,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SandboxShortcutEvent,
  SlotEntry,
  SystemInsets,
  TopBarDeclaration,
} from './types';

import {
  applyRemainingInsets,
  normalizeSystemInsets,
  sameSystemInsets,
} from './insets';

export {
  applyRemainingInsets,
  computeRemainingInsets,
  normalizeSystemInsets,
  sameSystemInsets,
  ZERO_SYSTEM_INSETS,
} from './insets';

export interface SandboxInitPayload {
  type: 'ride:init';
  bundle: string;
  module: string;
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
  subPath: string;
  /** First-frame remaining insets + host chromeTop; later updates use ride:insets. */
  insets?: SystemInsets; chromeTop?: number; keyboardAnimating?: boolean;
}

export interface SandboxRpcRequest {
  id: number;
  kind: string;
  payload: unknown;
}

export interface SandboxRpcResponse {
  id: number;
  ok: boolean;
  result?: unknown;
  error?: string;
}

export interface CapabilityCaller {
  bundle?: string;
  module?: string;
  sharedContextTopics?: string[];
}

export function parseModuleTarget(
  payload: unknown,
  caller?: CapabilityCaller,
): {
  bundle?: string;
  module: string;
  rawTarget: string;
} {
  const rawModule =
    typeof payload === 'object' &&
    payload !== null &&
    'module' in payload &&
    typeof (payload as { module?: unknown }).module === 'string'
      ? (payload as { module: string }).module.trim()
      : '';
  const rawBundle =
    typeof payload === 'object' &&
    payload !== null &&
    'bundle' in payload &&
    typeof (payload as { bundle?: unknown }).bundle === 'string'
      ? (payload as { bundle: string }).bundle.trim()
      : '';
  if (!rawModule || rawModule === 'self') {
    return {
      bundle: rawBundle || caller?.bundle,
      module: caller?.module ?? 'self',
      rawTarget: 'self',
    };
  }
  if (rawModule.includes('/')) {
    const slashIdx = rawModule.indexOf('/');
    const b = rawModule.slice(0, slashIdx);
    const m = rawModule.slice(slashIdx + 1);
    return {
      bundle: b || rawBundle || caller?.bundle,
      module: m,
      rawTarget: rawModule,
    };
  }
  return {
    bundle: rawBundle || undefined,
    module: rawModule,
    rawTarget: rawModule,
  };
}

function matchesTopicPattern(pattern: string, topic: string): boolean {
  if (pattern === '*') return true;
  if (pattern.endsWith('*')) {
    return topic.startsWith(pattern.slice(0, -1));
  }
  return pattern === topic;
}

function extractTopicName(payload: unknown): string {
  if (
    typeof payload === 'object' &&
    payload !== null &&
    'topic' in payload &&
    typeof (payload as { topic?: unknown }).topic === 'string'
  ) {
    return (payload as { topic: string }).topic.trim();
  }
  return '';
}

function isTargetCallAllowed(
  declared: ReadonlySet<string>,
  prefixes: readonly string[],
  payload: unknown,
  caller?: CapabilityCaller,
): boolean {
  if (prefixes.some((p) => declared.has(`${p}:*`))) return true;
  const target = parseModuleTarget(payload, caller);
  const sameModule =
    caller?.module !== undefined
      ? target.module === caller.module
      : target.rawTarget === 'self';
  const sameBundle =
    target.bundle === undefined ||
    (caller?.bundle !== undefined && target.bundle === caller.bundle);
  if (sameModule && sameBundle && prefixes.some((p) => declared.has(`${p}:self`))) {
    return true;
  }
  if (
    target.bundle &&
    prefixes.some(
      (p) =>
        declared.has(`${p}:${target.bundle}/*`) ||
        declared.has(`${p}:${target.bundle}/${target.module}`),
    )
  ) {
    return true;
  }
  const crossBundleMismatch =
    target.bundle !== undefined &&
    caller?.bundle !== undefined &&
    target.bundle !== caller.bundle;
  if (
    !crossBundleMismatch &&
    (target.bundle === undefined || target.bundle === caller?.bundle) &&
    target.module &&
    target.module !== 'self' &&
    prefixes.some((p) => declared.has(`${p}:${target.module}`))
  ) {
    return true;
  }
  return false;
}

function isTopicCallAllowed(
  declared: ReadonlySet<string>,
  mode: 'read' | 'write',
  topic: string,
  caller?: CapabilityCaller,
): boolean {
  if (!topic) return false;
  const shared = caller?.sharedContextTopics;
  if (Array.isArray(shared) && shared.length > 0) {
    if (!shared.some((pattern) => matchesTopicPattern(pattern, topic))) {
      return false;
    }
  }
  const prefix = `topic:${mode}:`;
  for (const cap of declared) {
    if (cap === 'topic:*' || cap === `topic:${mode}:*`) return true;
    if (cap.startsWith(prefix) && matchesTopicPattern(cap.slice(prefix.length), topic)) {
      return true;
    }
  }
  return false;
}

export function requiredCapability(
  kind: string,
  payload: unknown,
  caller?: CapabilityCaller,
): string | null {
  switch (kind) {
    case 'ext:http': {
      const target = parseModuleTarget(payload, caller);
      return `ext_http:${target.module}`;
    }
    case 'module:rpc': {
      const target = parseModuleTarget(payload, caller);
      return `rpc:${target.module}`;
    }
    case 'module:streamSubscribe': {
      const target = parseModuleTarget(payload, caller);
      return `module_stream:${target.module}`;
    }
    case 'module:streamUnsubscribe':
      return null;
    case 'slots:list':
      return 'slots:read';
    case 'slots:open':
    case 'slots:close':
      return 'slots:open';
    case 'storage:get':
    case 'storage:set':
    case 'storage:remove':
    case 'storage:keys':
      return 'storage:self';
    case 'topics:get':
    case 'topics:subscribe':
    case 'topics:unsubscribe': {
      const topic = extractTopicName(payload);
      return `topic:read:${topic || '*'}`;
    }
    case 'topics:publish': {
      const topic = extractTopicName(payload);
      return `topic:write:${topic || '*'}`;
    }
    case 'context:get':
      return null;
    case 'ui:toast':
      return 'ui.toast';
    case 'ui:copyText':
      return 'ui.clipboard';
    case 'ui:openUrl':
      return 'ui.open_url';
    case 'ui:pickFiles':
    case 'media:uploadPath':
      return 'ui.pick_files';
    case 'media:size':
    case 'media:streamInfo':
      return null;
    case 'ui:previewImage':
      return 'ui.preview';
    case 'navigation:navigateApp':
    case 'navigation:navigateModule':
    case 'navigation:goBack':
      return 'navigation';
    case 'layout:setTopBar': return 'layout.topbar';
    default:
      return `unknown:${kind}`;
  }
}

export function isCapabilityAllowed(
  declared: ReadonlySet<string>,
  kind: string,
  payload: unknown,
  caller?: CapabilityCaller,
): boolean {
  if (declared.has('*')) {
    if (
      (kind === 'topics:get' ||
        kind === 'topics:subscribe' ||
        kind === 'topics:publish') &&
      Array.isArray(caller?.sharedContextTopics) &&
      caller.sharedContextTopics.length > 0
    ) {
      const topic = extractTopicName(payload);
      return Boolean(
        topic && caller.sharedContextTopics.some((p) => matchesTopicPattern(p, topic)),
      );
    }
    return true;
  }
  if (kind === 'ext:http') {
    return isTargetCallAllowed(declared, ['ext_http', 'ext.http'], payload, caller);
  }
  if (kind === 'module:rpc') {
    return isTargetCallAllowed(
      declared,
      ['rpc', 'module_rpc', 'module.rpc'],
      payload,
      caller,
    );
  }
  if (kind === 'module:streamSubscribe') {
    return isTargetCallAllowed(declared, ['module_stream'], payload, caller);
  }
  // The shell already pushes the full context to the guest in the init
  // payload and via subscribe, so context:get exposes nothing new and
  // needs no capability declaration (ride-std-chat/workspace rely on it
  // to bootstrap without declaring context.read).
  if (
    kind === 'module:streamUnsubscribe' ||
    kind === 'media:size' ||
    kind === 'media:streamInfo' ||
    kind === 'context:get'
  ) {
    return true;
  }
  if (kind === 'slots:list') {
    return declared.has('slots:*') || declared.has('slots:read') || declared.has('slots:open');
  }
  if (kind === 'slots:open' || kind === 'slots:close') {
    return declared.has('slots:*') || declared.has('slots:open');
  }
  if (kind === 'media:uploadPath') {
    return (
      declared.has('ui.pick_files') ||
      declared.has('media:*') ||
      declared.has('media:upload')
    );
  }
  if (
    kind === 'storage:get' ||
    kind === 'storage:set' ||
    kind === 'storage:remove' ||
    kind === 'storage:keys'
  ) {
    return declared.has('storage:self') || declared.has('storage:*');
  }
  if (kind === 'topics:get' || kind === 'topics:subscribe') {
    return isTopicCallAllowed(declared, 'read', extractTopicName(payload), caller);
  }
  if (kind === 'topics:unsubscribe') {
    return true;
  }
  if (kind === 'topics:publish') {
    return isTopicCallAllowed(declared, 'write', extractTopicName(payload), caller);
  }
  const req = requiredCapability(kind, payload, caller);
  if (!req) return true;
  return declared.has(req);
}

/**
 * Shell-level type-agnostic topic broker gated by `topic:read:<scope>` / `topic:write:<scope>`.
 */
export class TopicBroker {
  private values = new Map<string, unknown>();
  private listeners = new Map<string, Set<(topic: string, value: unknown) => void>>();

  get(topic: string): unknown {
    return this.values.get(topic);
  }

  publish(topic: string, value: unknown): void {
    this.values.set(topic, value);
    const set = this.listeners.get(topic);
    if (set) {
      for (const cb of set) {
        cb(topic, value);
      }
    }
  }

  subscribe(topic: string, cb: (topic: string, value: unknown) => void): () => void {
    let set = this.listeners.get(topic);
    if (!set) {
      set = new Set();
      this.listeners.set(topic, set);
    }
    set.add(cb);
    return () => {
      const current = this.listeners.get(topic);
      if (!current) return;
      current.delete(cb);
      if (current.size === 0) {
        this.listeners.delete(topic);
      }
    };
  }

  clear(): void {
    this.values.clear();
    this.listeners.clear();
  }
}

export interface SandboxChannelHandle {
  pushTheme: (snapshot: RideThemeSnapshot) => void;
  pushContext: (context: RideModuleContext) => void;
  pushLocale: (locale: string) => void;
  pushSubPath: (subPath: string) => void;
  pushTopic: (topic: string, value: unknown) => void;
  pushInsets: (insets: SystemInsets, chromeTop?: number, keyboardAnimating?: boolean) => void;
  pushTopAction: (actionId: string) => void;
  dispose: () => void;
}

function sanitizeTargetPayload(
  payload: unknown,
  caller: CapabilityCaller,
): Record<string, unknown> {
  const base =
    typeof payload === 'object' && payload !== null
      ? { ...(payload as Record<string, unknown>) }
      : {};
  delete base.callerBundle;
  delete base.callerModule;
  const target = parseModuleTarget(base, caller);
  base.module = target.module;
  if (target.bundle !== undefined) {
    base.bundle = target.bundle;
  } else {
    delete base.bundle;
  }
  return base;
}

/**
 * Host-side L2 sandbox iframe MessageChannel handshake helper.
 * Transfers `port2` once on iframe load and enforces capability allowlists.
 */
export function attachSandboxChannel(opts: {
  iframe: HTMLIFrameElement;
  bundle: string;
  module: string;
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
  insets?: SystemInsets;
  chromeTop?: number;
  keyboardAnimating?: boolean;
  topicBroker?: TopicBroker;
  onStreamSubscribe?: (
    req: {
      bundle?: string;
      module?: string;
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
  // topic:read declaration (ride-std-workspace-ui declares the shared
  // active-agent topic without one and subscribes to it at boot).
  const capabilities = [
    ...new Set([
      ...opts.capabilities,
      ...(opts.sharedContextTopics ?? []).map((topic) => `topic:read:${topic}`),
    ]),
  ];
  const allowed = new Set(capabilities);
  const caller: CapabilityCaller = {
    bundle: opts.bundle,
    module: opts.module,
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
        error: `capability denied (${missing}) for module ${opts.module}`,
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
        bundle?: string;
        module?: string;
        channel?: string;
        filter?: unknown;
        localId?: string;
      };
      const localId = sanitized.localId || `stream-${req.id}`;
      try {
        const unsub = await opts.onStreamSubscribe(
          {
            bundle: sanitized.bundle,
            module: sanitized.module,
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
          error: err instanceof Error ? err.message : String(err),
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
        error: err instanceof Error ? err.message : String(err),
      } satisfies SandboxRpcResponse);
    }
  };

  const initPayload: SandboxInitPayload = {
    type: 'ride:init',
    bundle: opts.bundle,
    module: opts.module,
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
    pushTopAction(actionId) { channel.port1.postMessage({ type: 'ride:top-action', actionId }); },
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

export function applyThemeTokenSnapshot(snapshot: RideThemeSnapshot, root?: HTMLElement): void {
  const target = root ?? (typeof document !== 'undefined' ? document.documentElement : null);
  if (!target) return;
  target.setAttribute('data-theme', snapshot.mode);
  target.classList.toggle('dark', snapshot.mode === 'dark');
  if (snapshot.nativeVibrancy) {
    target.dataset.nativeVibrancy = 'true';
  } else {
    delete target.dataset.nativeVibrancy;
  }
  const glassTier =
    snapshot.glassTier ?? (snapshot.nativeVibrancy ? 'native-vibrancy' : undefined);
  if (glassTier) {
    target.dataset.glassTier = glassTier;
  } else {
    delete target.dataset.glassTier;
  }
  target.style.background = 'transparent';
  target.style.backgroundColor = 'transparent';
  for (const [name, value] of Object.entries(snapshot.tokens)) {
    target.style.setProperty(name, value);
  }
}

/**
 * Sandbox-side L2 client SDK initialized from the one-time `ride:init` MessageChannel port.
 */
export function createSandboxClientSdk(): Promise<RideModuleSdk> {
  return new Promise((resolve) => {
    const onInit = (event: MessageEvent<SandboxInitPayload>) => {
      const data = event.data;
      if (!data || data.type !== 'ride:init' || !event.ports || event.ports.length === 0) {
        return;
      }
      window.removeEventListener('message', onInit);
      const port = event.ports[0];
      let nextId = 1;
      let nextStreamSeq = 1;
      let currentTheme: RideThemeSnapshot = {
        ...data.themeSnapshot,
        nativeVibrancy: data.themeSnapshot.nativeVibrancy ?? data.nativeVibrancy,
        glassTier:
          data.themeSnapshot.glassTier ??
          data.glassTier ??
          (data.themeSnapshot.nativeVibrancy ?? data.nativeVibrancy
            ? 'native-vibrancy'
            : undefined),
      };
      let currentContext = data.context;
      let currentLocale = data.locale;
      let subPath = data.subPath || '/';
      let currentInsets = normalizeSystemInsets(data.insets); let currentChromeTop = data.chromeTop; let currentKeyboardAnimating = data.keyboardAnimating === true; let lastNotifiedInsets = currentInsets; let lastNotifiedChromeTop = currentChromeTop;
      const declared = new Set(data.capabilities);
      const caller: CapabilityCaller = {
        bundle: data.bundle,
        module: data.module,
        sharedContextTopics: data.sharedContextTopics,
      };
      const pending = new Map<
        number,
        { resolve: (v: unknown) => void; reject: (err: Error) => void }
      >();
      const themeListeners = new Set<(snap: RideThemeSnapshot) => void>();
      const contextListeners = new Set<(ctx: RideModuleContext) => void>();
      const topicListeners = new Map<string, Set<(value: unknown) => void>>();
      const streamListeners = new Map<string, (ev: ModuleStreamEvent) => void>();
      const insetListeners = new Set<(insets: SystemInsets) => void>();
      const topActionListeners = new Set<(actionId: string) => void>();

      applyThemeTokenSnapshot(currentTheme);
      // The theme snapshot carries inset variable expressions; the pushed
      // remaining values must win over them from the first frame on.
      applyRemainingInsets(currentInsets, undefined, currentChromeTop, currentKeyboardAnimating);

      const onKeyDown = (e: KeyboardEvent) => {
        if (e.defaultPrevented) return;
        if ((e.metaKey || e.ctrlKey) && !e.altKey) {
          const k = e.key.toLowerCase();
          if (k === 'k' || e.key === ',') {
            e.preventDefault();
            port.postMessage({
              type: 'ride:shortcut',
              shortcut: {
                key: e.key,
                code: e.code,
                metaKey: Boolean(e.metaKey),
                ctrlKey: Boolean(e.ctrlKey),
                shiftKey: Boolean(e.shiftKey),
                altKey: Boolean(e.altKey),
              } satisfies SandboxShortcutEvent,
            });
          }
        }
      };
      if (typeof window !== 'undefined') {
        window.addEventListener('keydown', onKeyDown);
      }

      port.onmessage = (msg: MessageEvent) => {
        const payload = msg.data as
          | SandboxRpcResponse
          | { type: 'ride:theme'; snapshot: RideThemeSnapshot }
          | { type: 'ride:context'; context: RideModuleContext }
          | { type: 'ride:locale'; locale: string }
          | { type: 'ride:subpath'; subPath: string }
          | { type: 'ride:topic'; topic: string; value: unknown }
          | { type: 'ride:stream'; streamId: string; event: ModuleStreamEvent }
          | { type: 'ride:insets'; insets: SystemInsets; chromeTop?: number; keyboardAnimating?: boolean }
          | { type: 'ride:top-action'; actionId: string }
          | { type: 'ride:dispose' }
          | undefined;
        if (!payload) return;
        if ('type' in payload && payload.type === 'ride:dispose') {
          if (typeof window !== 'undefined') {
            window.removeEventListener('keydown', onKeyDown);
          }
          streamListeners.clear(); topActionListeners.clear();
          return;
        }
        if ('id' in payload && typeof payload.id === 'number') {
          const entry = pending.get(payload.id);
          if (!entry) return;
          pending.delete(payload.id);
          if (payload.ok) {
            entry.resolve(payload.result);
          } else {
            entry.reject(new Error(payload.error ?? 'sandbox rpc failed'));
          }
          return;
        }
        if ('type' in payload) {
          if (payload.type === 'ride:theme') {
            currentTheme = payload.snapshot;
            applyThemeTokenSnapshot(currentTheme);
            applyRemainingInsets(currentInsets, undefined, currentChromeTop);
            for (const cb of themeListeners) cb(currentTheme);
          } else if (payload.type === 'ride:top-action') {
            for (const cb of topActionListeners) cb(payload.actionId);
          } else if (payload.type === 'ride:insets') {
            const next = normalizeSystemInsets(payload.insets); const nextChromeTop = payload.chromeTop ?? currentChromeTop; const nextAnimating = payload.keyboardAnimating ?? currentKeyboardAnimating;
            if (!sameSystemInsets(next, currentInsets) || nextChromeTop !== currentChromeTop || nextAnimating !== currentKeyboardAnimating) {
              currentInsets = next; currentChromeTop = nextChromeTop; currentKeyboardAnimating = nextAnimating;
              applyRemainingInsets(currentInsets, undefined, currentChromeTop, currentKeyboardAnimating);
              if (!currentKeyboardAnimating && (!sameSystemInsets(currentInsets, lastNotifiedInsets) || currentChromeTop !== lastNotifiedChromeTop)) {
                lastNotifiedInsets = currentInsets; lastNotifiedChromeTop = currentChromeTop; for (const cb of [...insetListeners]) cb({ ...currentInsets });
              }
            }
          } else if (payload.type === 'ride:context') {
            currentContext = payload.context;
            if (currentContext.locale) {
              currentLocale = currentContext.locale;
            }
            for (const cb of contextListeners) cb(currentContext);
          } else if (payload.type === 'ride:locale') {
            currentLocale = payload.locale;
          } else if (payload.type === 'ride:subpath') {
            subPath = payload.subPath || '/';
          } else if (payload.type === 'ride:topic') {
            const set = topicListeners.get(payload.topic);
            if (set) {
              for (const cb of set) cb(payload.value);
            }
          } else if (payload.type === 'ride:stream') {
            const cb = streamListeners.get(payload.streamId);
            if (cb) cb(payload.event);
          }
        }
      };

      const call = <T>(kind: string, payload?: unknown): Promise<T> =>
        new Promise((res, rej) => {
          const id = nextId++;
          pending.set(id, {
            resolve: (v) => res(v as T),
            reject: rej,
          });
          port.postMessage({ id, kind, payload } satisfies SandboxRpcRequest);
        });

      const sdk: RideModuleSdk = {
        ext: {
          http: (opts) => call('ext:http', opts),
        },
        rpc: {
          call: (opts) => call('module:rpc', opts),
        },
        stream: {
          subscribe: <T = unknown>(
            opts: { bundle?: string; module?: string; channel: string; filter?: unknown },
            cb: (event: ModuleStreamEvent<T>) => void,
          ) => {
            if (!isCapabilityAllowed(declared, 'module:streamSubscribe', opts, caller)) {
              const missing = requiredCapability('module:streamSubscribe', opts, caller);
              throw new Error(`capability denied (${missing}) for module ${data.module}`);
            }
            const localId = `stream-${nextStreamSeq++}`;
            streamListeners.set(localId, cb as (ev: ModuleStreamEvent) => void);
            void call('module:streamSubscribe', { ...opts, localId }).catch(() => {});
            return () => {
              streamListeners.delete(localId);
              void call('module:streamUnsubscribe', { localId }).catch(() => {});
            };
          },
        },
        slots: {
          list: (slotId) => call<SlotEntry[]>('slots:list', { slotId }),
          open: (opts) => call<void>('slots:open', opts),
          close: (slotId) => call<void>('slots:close', { slotId }),
        },
        media: {
          uploadPath: (scope, path, target) =>
            call<string>('media:uploadPath', { scope, path, ...(target ?? {}) }),
          size: (scope, path, target) =>
            call<[number, number] | null>('media:size', { scope, path, ...(target ?? {}) }),
          streamInfo: () => call<MediaProxyInfo | null>('media:streamInfo', {}),
        },
        storage: {
          get: <T = unknown>(key: string) => call<T | null>('storage:get', { key }),
          set: (key, value) => call('storage:set', { key, value }),
          remove: (key) => call('storage:remove', { key }),
          keys: () => call<string[]>('storage:keys', {}),
        },
        topics: {
          get: <T = unknown>(topic: string) => call<T | undefined>('topics:get', { topic }),
          publish: (topic, value) => call('topics:publish', { topic, value }),
          subscribe: <T = unknown>(topic: string, cb: (value: T) => void) => {
            if (!isCapabilityAllowed(declared, 'topics:subscribe', { topic }, caller)) {
              const missing = requiredCapability('topics:subscribe', { topic }, caller);
              throw new Error(`capability denied (${missing}) for module ${data.module}`);
            }
            let set = topicListeners.get(topic);
            if (!set) {
              set = new Set();
              topicListeners.set(topic, set);
            }
            const listener = cb as (value: unknown) => void;
            set.add(listener);
            void call('topics:subscribe', { topic }).catch(() => {});
            return () => {
              const current = topicListeners.get(topic);
              if (!current) return;
              current.delete(listener);
              if (current.size === 0) {
                topicListeners.delete(topic);
                void call('topics:unsubscribe', { topic }).catch(() => {});
              }
            };
          },
        },
        context: {
          get: () => call<RideModuleContext>('context:get'),
          subscribe: (cb) => {
            contextListeners.add(cb);
            cb(currentContext);
            return () => contextListeners.delete(cb);
          },
        },
        theme: {
          getSnapshot: () => currentTheme,
          onChange: (cb) => {
            themeListeners.add(cb);
            return () => themeListeners.delete(cb);
          },
        },
        navigation: {
          getSubPath: () => subPath,
          pushSubPath: (next) => {
            subPath = next;
          },
          navigateApp: (targetRoute) => call('navigation:navigateApp', { targetRoute }),
          navigateModule: (bundle, module, path = '/', params = {}) =>
            call('navigation:navigateModule', { bundle, module, path, params }),
          goBack: () => call('navigation:goBack'),
        },
        ui: {
          toast: (message, severity) => {
            void call('ui:toast', { message, severity });
          },
          copyText: (text) => call('ui:copyText', { text }),
          openUrl: (url) => call('ui:openUrl', { url }),
          pickFiles: (opts) => call<PickedFileMeta[]>('ui:pickFiles', opts),
          previewImage: (src, alt) => call<void>('ui:previewImage', { src, alt }),
        },
        layout: {
          getSafeAreaInsets: () => ({
            top: currentInsets.top,
            right: currentInsets.right,
            bottom: currentInsets.bottom,
            left: currentInsets.left,
          }),
          getKeyboardHeight: () => currentInsets.ime,
          subscribeInsets: (cb) => {
            insetListeners.add(cb);
            cb({ ...currentInsets });
            return () => {
              insetListeners.delete(cb);
            };
          },
          getPlatform: () => data.platform,
          getLocale: () => currentLocale,
          topBar: {
            setTopBar: (decl: TopBarDeclaration | null) => void call('layout:setTopBar', { decl }).catch(() => {}),
            onTopAction: (cb: (actionId: string) => void) => { topActionListeners.add(cb); return () => topActionListeners.delete(cb); },
          },
        },
      };
      resolve(sdk);
    };

    window.addEventListener('message', onInit);
  });
}

export { SandboxLruPool, type LruSandboxEntry } from './sandboxPool';
