import type { ThemePreference } from '@ride/tokens';
import type {
  GlassTier,
  LocalePreference,
  MediaProxyInfo,
  ModuleStreamEvent,
  NavigationStateSnapshot,
  PickedFileMeta,
  PlatformName,
  PreferencesSnapshot,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SandboxShortcutEvent,
  SlotEntry,
  SystemInsets,
} from './types';

import {
  applyRemainingInsets,
  normalizeSystemInsets,
  sameSystemInsets,
} from './insets';
import { installNativeContextMenuGuard } from './contextMenu';
import { createSubPathController } from './navigation';

export {
  applyRemainingInsets,
  computeRemainingInsets,
  normalizeSystemInsets,
  sameSystemInsets,
  ZERO_SYSTEM_INSETS,
} from './insets';

export interface SandboxInitPayload {
  type: 'ride:init';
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
  subPath: string;
  navigationState?: NavigationStateSnapshot;
  preferences?: PreferencesSnapshot;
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
  id?: string;
  sharedContextTopics?: string[];
}

export function parseModuleTarget(
  payload: unknown,
  caller?: CapabilityCaller,
): {
  target: string;
  rawTarget: string;
} {
  const rawTarget =
    typeof payload === 'object' &&
    payload !== null &&
    'target' in payload &&
    typeof (payload as { target?: unknown }).target === 'string'
      ? (payload as { target: string }).target.trim()
      : '';
  if (!rawTarget || rawTarget === 'self') {
    return {
      target: caller?.id ?? 'self',
      rawTarget: 'self',
    };
  }
  return {
    target: rawTarget,
    rawTarget,
  };
}

function matchesTopicPattern(pattern: string, topic: string): boolean {
  if (pattern === '*') return true;
  if (pattern.endsWith('*')) {
    return topic.startsWith(pattern.slice(0, -1));
  }
  return pattern === topic;
}

export function extractTopicName(payload: unknown): string {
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
  const sameSelf =
    target.rawTarget === 'self' || (caller?.id !== undefined && target.target === caller.id);
  if (sameSelf && prefixes.some((p) => declared.has(`${p}:self`))) {
    return true;
  }
  if (target.target.startsWith('interface:')) {
    const iface = target.target.slice('interface:'.length);
    return prefixes.some(
      (p) => declared.has(`${p}:interface:${iface}`) || declared.has(`${p}:${target.target}`),
    );
  }
  return (
    Boolean(target.target) &&
    target.target !== 'self' &&
    prefixes.some((p) => declared.has(`${p}:${target.target}`))
  );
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
      return `ext_http:${target.target}`;
    }
    case 'module:rpc': {
      const target = parseModuleTarget(payload, caller);
      return `rpc:${target.target}`;
    }
    case 'module:streamSubscribe': {
      const target = parseModuleTarget(payload, caller);
      return `module_stream:${target.target}`;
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
    case 'navigation:pushSubPath':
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
    case 'navigation:getState':
    case 'navigation:openCommandPalette':
      return 'navigation';
    case 'preferences:get':
    case 'preferences:setTheme':
    case 'preferences:setLocale':
      return 'preferences';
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
    kind === 'context:get' ||
    kind === 'navigation:pushSubPath'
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

export {
  attachSandboxChannel,
  formatSandboxError,
  type SandboxChannelHandle,
} from './sandboxChannel';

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
      let currentNavState = data.navigationState;
      let currentPreferences = data.preferences;
      let currentInsets = normalizeSystemInsets(data.insets); let currentChromeTop = data.chromeTop; let currentKeyboardAnimating = data.keyboardAnimating === true; let lastNotifiedInsets = currentInsets; let lastNotifiedChromeTop = currentChromeTop;
      const declared = new Set(data.capabilities);
      const caller: CapabilityCaller = {
        id: data.id,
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
      const navStateListeners = new Set<(state: NavigationStateSnapshot) => void>();
      const preferencesListeners = new Set<(prefs: PreferencesSnapshot) => void>();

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
      let disposeContextMenuGuard = () => {};
      if (typeof window !== 'undefined') {
        window.addEventListener('keydown', onKeyDown);
        disposeContextMenuGuard = installNativeContextMenuGuard();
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
          | { type: 'ride:nav-state'; state: NavigationStateSnapshot }
          | { type: 'ride:preferences'; prefs: PreferencesSnapshot }
          | { type: 'ride:dispose' }
          | undefined;
        if (!payload) return;
        if ('type' in payload && payload.type === 'ride:dispose') {
          if (typeof window !== 'undefined') {
            window.removeEventListener('keydown', onKeyDown);
          }
          disposeContextMenuGuard();
          subPaths.dispose();
          streamListeners.clear(); navStateListeners.clear(); preferencesListeners.clear();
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
          } else if (payload.type === 'ride:nav-state') {
            currentNavState = payload.state;
            for (const cb of navStateListeners) cb(currentNavState);
          } else if (payload.type === 'ride:preferences') {
            currentPreferences = payload.prefs;
            for (const cb of preferencesListeners) cb(currentPreferences);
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
            subPaths.applyHostSubPath(payload.subPath || '/');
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

      const subPaths = createSubPathController({
        initialSubPath: data.subPath || '/',
        bindChildFrame: true,
        onEmit: (next, pushOpts) => {
          void call('navigation:pushSubPath', {
            subPath: next,
            replace: Boolean(pushOpts?.replace),
          }).catch(() => {});
        },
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
            opts: { target?: string; channel: string; filter?: unknown },
            cb: (event: ModuleStreamEvent<T>) => void,
          ) => {
            if (!isCapabilityAllowed(declared, 'module:streamSubscribe', opts, caller)) {
              const missing = requiredCapability('module:streamSubscribe', opts, caller);
              throw new Error(`capability denied (${missing}) for module ${data.id}`);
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
            call<string>('media:uploadPath', { scope, path, ...(target ? { target } : {}) }),
          size: (scope, path, target) =>
            call<[number, number] | null>('media:size', {
              scope,
              path,
              ...(target ? { target } : {}),
            }),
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
              throw new Error(`capability denied (${missing}) for module ${data.id}`);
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
          getSubPath: subPaths.getSubPath,
          pushSubPath: subPaths.pushSubPath,
          subscribeSubPath: subPaths.subscribeSubPath,
          navigateApp: (targetRoute) => call('navigation:navigateApp', { targetRoute }),
          navigateModule: (target, path = '/', params = {}) =>
            call('navigation:navigateModule', { target, path, params }),
          goBack: () => call('navigation:goBack'),
          getState: () => call<NavigationStateSnapshot>('navigation:getState'),
          subscribeState: (cb) => {
            if (!isCapabilityAllowed(declared, 'navigation:getState', undefined, caller)) {
              throw new Error(`capability denied (navigation) for module ${data.id}`);
            }
            navStateListeners.add(cb);
            if (currentNavState) cb(currentNavState);
            else {
              void call<NavigationStateSnapshot>('navigation:getState').then((s) => {
                if (!currentNavState) currentNavState = s;
                if (navStateListeners.has(cb)) cb(currentNavState);
              }).catch(() => {});
            }
            return () => navStateListeners.delete(cb);
          },
          openCommandPalette: () => call('navigation:openCommandPalette'),
        },
        preferences: {
          get: () => call<PreferencesSnapshot>('preferences:get'),
          setTheme: (theme: ThemePreference) => call('preferences:setTheme', { theme }),
          setLocale: (locale: LocalePreference) => call('preferences:setLocale', { locale }),
          subscribe: (cb) => {
            if (!isCapabilityAllowed(declared, 'preferences:get', undefined, caller)) {
              throw new Error(`capability denied (preferences) for module ${data.id}`);
            }
            preferencesListeners.add(cb);
            if (currentPreferences) cb(currentPreferences);
            else {
              void call<PreferencesSnapshot>('preferences:get').then((p) => {
                if (!currentPreferences) currentPreferences = p;
                if (preferencesListeners.has(cb)) cb(currentPreferences);
              }).catch(() => {});
            }
            return () => preferencesListeners.delete(cb);
          },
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
        },
      };
      resolve(sdk);
    };

    window.addEventListener('message', onInit);
  });
}

export { SandboxLruPool, type LruSandboxEntry } from './sandboxPool';
