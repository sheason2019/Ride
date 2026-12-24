import type {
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

export interface SandboxClientSdkHooks {
  onInit?: (sdk: RideModuleSdk, init: SandboxInitPayload) => void;
  onDispose?: () => void;
}

function normalizeChromeTop(raw: unknown): number {
  const num = Number(raw ?? 0);
  return Number.isFinite(num) && num > 0 ? num : 0;
}

/**
 * Thin cross-origin shell UI bridge initialized from the one-time `ride:init` MessageChannel port.
 *
 * Coordinates shell-only concerns (theme, safe-area insets, host navigation, shared UI preferences).
 * Business data/RPC/SSE/media traffic talks directly to the module's own subdomain HTTP origin.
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
      const pending = new Map<
        number,
        { resolve: (v: unknown) => void; reject: (err: Error) => void }
      >();
      const themeListeners = new Set<(snap: RideThemeSnapshot) => void>();
      const contextListeners = new Set<(ctx: RideModuleContext) => void>();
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
            entry.reject(new Error(payload.error ?? 'host bridge call failed'));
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
