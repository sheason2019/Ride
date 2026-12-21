import type {
  MediaProxyInfo,
  ModuleStreamEvent,
  NavigationStateSnapshot,
  PlatformName,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SandboxLayoutMeta,
  SharedStateMap,
  SubscribeInsetsOptions,
  SystemInsets,
} from './types';

import { normalizeSystemInsets, sameSystemInsets } from './insets';
import { createSubPathController } from './navigation';

export {
  applyRemainingInsets,
  normalizeSystemInsets,
  sameSystemInsets,
  ZERO_SYSTEM_INSETS,
} from './insets';

export interface SandboxInitPayload {
  type: 'ride:init';
  id: string;
  storageKey: string;
  capabilities: string[];
  themeSnapshot: RideThemeSnapshot;
  context: RideModuleContext;
  platform: PlatformName;
  subPath: string;
  navigationState?: NavigationStateSnapshot;
  sharedState?: SharedStateMap;
  /** First-frame remaining insets & titlebar height; later updates use ride:insets. */
  insets?: SystemInsets;
  windowChromeTop?: number;
  keyboardAnimating?: boolean;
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

function missingStatePatchCapability(
  declared: ReadonlySet<string>,
  payload: unknown,
): string | null {
  if (declared.has('*') || declared.has('state:*') || declared.has('state:write')) {
    return null;
  }
  const entries =
    typeof payload === 'object' &&
    payload !== null &&
    'entries' in payload &&
    typeof (payload as { entries?: unknown }).entries === 'object' &&
    (payload as { entries?: unknown }).entries !== null
      ? (payload as { entries: Record<string, unknown> }).entries
      : null;
  if (!entries) {
    return 'state:write';
  }
  const keys = Object.keys(entries);
  if (keys.length === 0) {
    return 'state:write';
  }
  for (const key of keys) {
    if (!declared.has(`state:${key}`)) {
      return `state:${key}`;
    }
  }
  return null;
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
    case 'context:get':
    case 'navigation:pushSubPath':
    case 'media:streamInfo':
    case 'state:load':
      return null;
    case 'navigation:navigateApp':
    case 'navigation:navigateModule':
    case 'navigation:goBack':
    case 'navigation:getState':
      return 'navigation';
    case 'state:patch':
      return missingStatePatchCapability(new Set(), payload);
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
    return true;
  }
  if (kind === 'ext:http') {
    return isTargetCallAllowed(declared, ['ext_http', 'ext.http'], payload, caller);
  }
  if (kind === 'module:rpc') {
    return isTargetCallAllowed(declared, ['rpc', 'module_rpc', 'module.rpc'], payload, caller);
  }
  if (kind === 'module:streamSubscribe') {
    return isTargetCallAllowed(declared, ['module_stream'], payload, caller);
  }
  if (kind === 'state:patch') {
    return missingStatePatchCapability(declared, payload) === null;
  }
  if (
    kind === 'module:streamUnsubscribe' ||
    kind === 'media:streamInfo' ||
    kind === 'context:get' ||
    kind === 'navigation:pushSubPath' ||
    kind === 'state:load'
  ) {
    return true;
  }
  const req = requiredCapability(kind, payload, caller);
  if (!req) return true;
  return declared.has(req);
}

export interface SandboxClientSdkHooks {
  onInit?: (sdk: RideModuleSdk, init: SandboxInitPayload) => void;
  onDispose?: () => void;
}

function normalizeChromeTop(raw: unknown): number {
  const num = Number(raw ?? 0);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

/**
 * Sandbox-side L2 client SDK initialized from the one-time `ride:init` MessageChannel port.
 *
 * Strictly zero-side-effect: never mutates documentElement styles/classes/attributes
 * and never attaches global keydown or contextmenu listeners.
 */
export function createSandboxClientSdk(hooks?: SandboxClientSdkHooks): Promise<RideModuleSdk> {
  return new Promise<RideModuleSdk>((resolve) => {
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
        mode: data.themeSnapshot.mode,
        nativeVibrancy: data.themeSnapshot.nativeVibrancy,
        glassTier:
          data.themeSnapshot.glassTier ??
          (data.themeSnapshot.nativeVibrancy ? 'native-vibrancy' : undefined),
      };
      let currentContext = data.context;
      let currentLocale = data.context.locale || 'en';
      let currentNavState = data.navigationState;
      let currentSharedState: SharedStateMap = data.sharedState ?? {};
      let hasInitialSharedState = data.sharedState !== undefined;
      let currentInsets = normalizeSystemInsets(data.insets);
      let currentWindowChromeTop = normalizeChromeTop(data.windowChromeTop);
      let currentKeyboardAnimating = data.keyboardAnimating === true;
      let lastSettledInsets = currentInsets;
      let lastSettledWindowChromeTop = currentWindowChromeTop;
      const declared = new Set(data.capabilities);
      const caller: CapabilityCaller = { id: data.id };
      const pending = new Map<
        number,
        { resolve: (v: unknown) => void; reject: (err: Error) => void }
      >();
      const themeListeners = new Set<(snap: RideThemeSnapshot) => void>();
      const contextListeners = new Set<(ctx: RideModuleContext) => void>();
      const streamListeners = new Map<string, (ev: ModuleStreamEvent) => void>();
      const insetListeners = new Set<(insets: SystemInsets, meta: SandboxLayoutMeta) => void>();
      const frameInsetListeners = new Set<
        (insets: SystemInsets, meta: SandboxLayoutMeta) => void
      >();
      const navStateListeners = new Set<(state: NavigationStateSnapshot) => void>();
      const stateListeners = new Set<
        (state: SharedStateMap, changedKeys: string[]) => void
      >();

      const currentMeta = (): SandboxLayoutMeta => ({
        windowChromeTop: currentWindowChromeTop,
        keyboardAnimating: currentKeyboardAnimating,
      });

      port.onmessage = (msg: MessageEvent) => {
        const payload = msg.data as
          | SandboxRpcResponse
          | { type: 'ride:theme'; snapshot: RideThemeSnapshot }
          | { type: 'ride:context'; context: RideModuleContext }
          | { type: 'ride:subpath'; subPath: string }
          | { type: 'ride:stream'; streamId: string; event: ModuleStreamEvent }
          | {
              type: 'ride:insets';
              insets: SystemInsets;
              keyboardAnimating?: boolean;
              windowChromeTop?: number;
            }
          | { type: 'ride:nav-state'; state: NavigationStateSnapshot }
          | { type: 'ride:state'; state: SharedStateMap; changedKeys?: string[] }
          | { type: 'ride:dispose' }
          | undefined;
        if (!payload) return;
        if ('type' in payload && payload.type === 'ride:dispose') {
          subPaths.dispose();
          streamListeners.clear();
          navStateListeners.clear();
          stateListeners.clear();
          insetListeners.clear();
          frameInsetListeners.clear();
          hooks?.onDispose?.();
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
            currentTheme = {
              mode: payload.snapshot.mode,
              nativeVibrancy: payload.snapshot.nativeVibrancy,
              glassTier: payload.snapshot.glassTier,
            };
            for (const cb of themeListeners) cb(currentTheme);
          } else if (payload.type === 'ride:nav-state') {
            currentNavState = payload.state;
            for (const cb of navStateListeners) cb(currentNavState);
          } else if (payload.type === 'ride:state') {
            currentSharedState = payload.state;
            hasInitialSharedState = true;
            const changedKeys = payload.changedKeys ?? Object.keys(currentSharedState);
            for (const cb of stateListeners) cb(currentSharedState, changedKeys);
          } else if (payload.type === 'ride:insets') {
            const next = normalizeSystemInsets(payload.insets);
            const nextWindowChromeTop =
              payload.windowChromeTop !== undefined
                ? normalizeChromeTop(payload.windowChromeTop)
                : currentWindowChromeTop;
            const nextAnimating = payload.keyboardAnimating ?? currentKeyboardAnimating;
            if (
              !sameSystemInsets(next, currentInsets) ||
              nextWindowChromeTop !== currentWindowChromeTop ||
              nextAnimating !== currentKeyboardAnimating
            ) {
              currentInsets = next;
              currentWindowChromeTop = nextWindowChromeTop;
              currentKeyboardAnimating = nextAnimating;
              const meta = currentMeta();
              for (const cb of [...frameInsetListeners]) {
                cb({ ...currentInsets }, meta);
              }
              if (
                !currentKeyboardAnimating &&
                (!sameSystemInsets(currentInsets, lastSettledInsets) ||
                  currentWindowChromeTop !== lastSettledWindowChromeTop)
              ) {
                lastSettledInsets = currentInsets;
                lastSettledWindowChromeTop = currentWindowChromeTop;
                for (const cb of [...insetListeners]) {
                  cb({ ...currentInsets }, meta);
                }
              }
            }
          } else if (payload.type === 'ride:context') {
            currentContext = payload.context;
            if (currentContext.locale) {
              currentLocale = currentContext.locale;
            }
            for (const cb of contextListeners) cb(currentContext);
          } else if (payload.type === 'ride:subpath') {
            subPaths.applyHostSubPath(payload.subPath || '/');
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
        media: {
          streamInfo: () => call<MediaProxyInfo | null>('media:streamInfo', {}),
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
              void call<NavigationStateSnapshot>('navigation:getState')
                .then((s) => {
                  if (!currentNavState) currentNavState = s;
                  if (navStateListeners.has(cb)) cb(currentNavState);
                })
                .catch(() => {});
            }
            return () => navStateListeners.delete(cb);
          },
        },
        state: {
          getSnapshot: () => ({ ...currentSharedState }),
          get: <T = unknown>(key: string) => currentSharedState[key] as T | undefined,
          load: async () => {
            const loaded = await call<SharedStateMap>('state:load');
            currentSharedState = loaded;
            hasInitialSharedState = true;
            return { ...currentSharedState };
          },
          patch: async (entries: Record<string, unknown>) => {
            const updated = await call<SharedStateMap>('state:patch', { entries });
            currentSharedState = updated;
            hasInitialSharedState = true;
            return { ...currentSharedState };
          },
          set: async (key: string, value: unknown) => {
            const updated = await call<SharedStateMap>('state:patch', {
              entries: { [key]: value },
            });
            currentSharedState = updated;
            hasInitialSharedState = true;
            return { ...currentSharedState };
          },
          subscribe: (cb) => {
            stateListeners.add(cb);
            if (hasInitialSharedState) {
              cb(currentSharedState, Object.keys(currentSharedState));
            } else {
              void call<SharedStateMap>('state:load')
                .then((loaded) => {
                  if (!hasInitialSharedState) {
                    currentSharedState = loaded;
                    hasInitialSharedState = true;
                  }
                  if (stateListeners.has(cb)) {
                    cb(currentSharedState, Object.keys(currentSharedState));
                  }
                })
                .catch(() => {});
            }
            return () => stateListeners.delete(cb);
          },
        },
        layout: {
          getSafeAreaInsets: () => ({
            top: currentInsets.top,
            right: currentInsets.right,
            bottom: currentInsets.bottom,
            left: currentInsets.left,
          }),
          getKeyboardHeight: () => currentInsets.ime,
          getWindowChromeTop: () => currentWindowChromeTop,
          isKeyboardAnimating: () => currentKeyboardAnimating,
          subscribeInsets: (
            cb: (insets: SystemInsets, meta: SandboxLayoutMeta) => void,
            opts?: SubscribeInsetsOptions,
          ) => {
            const targetSet = opts?.includeAnimationFrames ? frameInsetListeners : insetListeners;
            targetSet.add(cb);
            cb({ ...currentInsets }, currentMeta());
            return () => {
              targetSet.delete(cb);
            };
          },
          getPlatform: () => data.platform,
          getLocale: () => currentLocale,
        },
      };
      hooks?.onInit?.(sdk, data);
      resolve(sdk);
    };

    window.addEventListener('message', onInit);
    if (typeof document !== 'undefined' && document.readyState === 'complete') {
      window.parent?.postMessage({ type: 'ride:request-init' }, '*');
    }
  });
}
