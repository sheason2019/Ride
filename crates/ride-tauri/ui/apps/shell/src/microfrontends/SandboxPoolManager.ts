import { createContext, useContext } from 'react';
import type {
  ExtHttpReply,
  MediaProxyInfo,
  ModuleStreamEvent,
  NavigationStateSnapshot,
  PlatformName,
  RideModuleContext,
  RideThemeSnapshot,
  SharedStateMap,
  SystemInsets,
} from '@ride/sdk';
import {
  isAllowedRemoteUiUrl,
  resolveL2ModuleEntry,
  type SyncedUiModule,
} from '../state/hostApi';
import type { SandboxChannelHandle } from './sandboxChannel';
import { SandboxLruPool } from './sandboxPool';

export interface SandboxSlot {
  key: string;
  mountSeq: number;
  mod: SyncedUiModule;
  src: string;
  remoteUiUrl?: string;
  subPath: string;
  routeParams: Record<string, unknown>;
  channel: SandboxChannelHandle | null;
  lastInsets?: SystemInsets;
  lastWindowChromeTop?: number;
}

export interface SandboxEnvironmentState {
  themeSnapshot: RideThemeSnapshot;
  locale: string;
  baseContext: RideModuleContext;
  platform: PlatformName;
  /** Host desktop titlebar / traffic-light strip height pushed to guests as windowChromeTop. */
  windowChromeTop?: number;
  navigationState?: NavigationStateSnapshot;
  sharedState?: SharedStateMap;
}

export interface L2HostAdapter {
  moduleExtHttp?: <Res = unknown>(
    caller: string,
    target: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ) => Promise<ExtHttpReply<Res>>;
  moduleRpc?: <Res = unknown>(
    caller: string,
    target: string,
    request: unknown,
    channel?: string | null,
  ) => Promise<Res>;
  moduleStreamSubscribe?: <T = unknown>(
    caller: string,
    target: string,
    channel: string,
    onEvent: (event: ModuleStreamEvent<T>) => void,
    filter?: unknown,
  ) => Promise<string>;
  moduleStreamUnsubscribe?: (streamId: string) => Promise<boolean>;
  mediaStreamInfo?: () => Promise<MediaProxyInfo | null>;
  onPushSubPath?: (moduleId: string, subPath: string, opts?: { replace?: boolean }) => void;
  navigateApp?: (route: string) => Promise<void>;
  navigateModule?: (
    target: string,
    path: string,
    params: Record<string, unknown>,
  ) => Promise<void>;
  goBack?: () => Promise<void>;
  stateLoad?: () => Promise<SharedStateMap>;
  statePatch?: (caller: string, entries: Record<string, unknown>) => Promise<SharedStateMap>;
}

export class SandboxPoolManager {
  private pool: SandboxLruPool<SandboxSlot>;
  private listeners = new Set<() => void>();
  private mountCounter = 0;
  private snapshotCache: SandboxSlot[] | null = null;
  private env: SandboxEnvironmentState;

  constructor(maxSize: number, initialEnv: SandboxEnvironmentState) {
    this.env = initialEnv;
    this.pool = new SandboxLruPool<SandboxSlot>(maxSize, (evicted) => {
      evicted.value.channel?.dispose();
    });
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => {
      this.listeners.delete(cb);
    };
  };

  private notify(): void {
    this.snapshotCache = null;
    for (const cb of this.listeners) {
      cb();
    }
  }

  getEnvironment(): SandboxEnvironmentState {
    return this.env;
  }

  getSlots(): SandboxSlot[] {
    if (this.snapshotCache) return this.snapshotCache;
    const all = this.pool
      .values()
      .map((entry) => entry.value)
      .sort((a, b) => a.mountSeq - b.mountSeq);
    this.snapshotCache = all;
    return all;
  }

  setMaxSize(next: number): void {
    const evicted = this.pool.setMaxSize(next);
    if (evicted.length > 0) {
      this.notify();
    }
  }

  buildSlotContext(
    slot: Pick<SandboxSlot, 'mod' | 'subPath' | 'routeParams'>,
  ): RideModuleContext {
    return {
      ...this.env.baseContext,
      moduleIdentity: {
        id: slot.mod.id,
        storageKey: slot.mod.storage_key,
      },
      routePath: slot.subPath,
      routeParams: slot.routeParams,
      theme: this.env.themeSnapshot.mode,
      locale: this.env.locale,
      nativeVibrancy: Boolean(this.env.themeSnapshot.nativeVibrancy),
      glassTier:
        this.env.themeSnapshot.glassTier ??
        (this.env.themeSnapshot.nativeVibrancy ? 'native-vibrancy' : undefined),
    };
  }

  updateSlotSubPath(key: string, subPath: string): void {
    const existing = this.pool.get(key);
    if (!existing) return;
    existing.value.subPath = subPath;
    this.pool.updateSubPath(key, subPath);
  }

  activate(opts: {
    mod: SyncedUiModule;
    subPath: string;
    routeParams?: Record<string, unknown>;
  }): SandboxSlot {
    const key = opts.mod.id;
    const routeParams = opts.routeParams ?? {};
    const resolved = resolveL2ModuleEntry(opts.mod, this.env.platform);
    const remoteUiUrl = isAllowedRemoteUiUrl(opts.mod.ui.remote_url)
      ? opts.mod.ui.remote_url!.trim()
      : undefined;
    const existing = this.pool.get(key);
    if (
      existing &&
      existing.value.src === resolved.iframeSrc &&
      existing.value.remoteUiUrl === remoteUiUrl &&
      existing.value.mod.version === opts.mod.version &&
      existing.value.mod.ui_sha256 === opts.mod.ui_sha256 &&
      (existing.value.mod.ui.remote_url ?? null) === (opts.mod.ui.remote_url ?? null)
    ) {
      const slot = existing.value;
      const subPathChanged = slot.subPath !== opts.subPath;
      slot.mod = opts.mod;
      slot.subPath = opts.subPath;
      slot.routeParams = routeParams;
      this.pool.updateSubPath(key, opts.subPath);
      if (subPathChanged) {
        slot.channel?.pushSubPath(opts.subPath);
      }
      slot.channel?.pushContext(this.buildSlotContext(slot));
      return slot;
    }

    const slot: SandboxSlot = {
      key,
      mountSeq: ++this.mountCounter,
      mod: opts.mod,
      src: resolved.iframeSrc,
      remoteUiUrl,
      subPath: opts.subPath,
      routeParams,
      channel: null,
    };
    this.pool.put(key, slot, opts.subPath);
    this.notify();
    return slot;
  }

  reconcileModules(uiModules: SyncedUiModule[]): void {
    const active = new Map<string, SyncedUiModule>();
    for (const mod of uiModules) {
      active.set(mod.id, mod);
    }
    const updatedSlots: SandboxSlot[] = [];
    const removed = this.pool.retain((entry) => {
      const slot = entry.value;
      const found = active.get(slot.mod.id);
      if (!found) return false;
      const codeUnchanged =
        found.version === slot.mod.version &&
        found.ui_sha256 === slot.mod.ui_sha256 &&
        (found.ui.remote_url ?? null) === (slot.mod.ui.remote_url ?? null) &&
        found.ui.entry === slot.mod.ui.entry;
      if (!codeUnchanged) {
        return false;
      }
      const metaChanged =
        slot.mod.ui !== found.ui &&
        JSON.stringify([slot.mod.ui.routes, slot.mod.ui.capabilities]) !==
          JSON.stringify([found.ui.routes, found.ui.capabilities]);
      slot.mod = found;
      if (metaChanged) {
        updatedSlots.push(slot);
      }
      return true;
    });
    for (const slot of updatedSlots) {
      slot.channel?.pushContext(this.buildSlotContext(slot));
    }
    if (removed.length > 0 || updatedSlots.length > 0) {
      this.notify();
    }
  }

  resetForDaemonSwitch(): void {
    const hadSlots = this.pool.size() > 0;
    this.pool.clear();
    if (hadSlots) {
      this.notify();
    }
  }

  syncEnvironment(next: SandboxEnvironmentState): void {
    const themeChanged =
      this.env.themeSnapshot !== next.themeSnapshot ||
      this.env.themeSnapshot.mode !== next.themeSnapshot.mode ||
      this.env.themeSnapshot.nativeVibrancy !== next.themeSnapshot.nativeVibrancy ||
      this.env.themeSnapshot.glassTier !== next.themeSnapshot.glassTier;
    const localeChanged = this.env.locale !== next.locale;
    const windowChromeTopChanged = this.env.windowChromeTop !== next.windowChromeTop;
    const navStateChanged =
      next.navigationState !== undefined &&
      this.env.navigationState !== next.navigationState &&
      JSON.stringify(this.env.navigationState) !== JSON.stringify(next.navigationState);
    const prevShared = this.env.sharedState;
    const nextShared = next.sharedState;
    const changedStateKeys: string[] = [];
    if (nextShared !== undefined && prevShared !== nextShared) {
      const keys = new Set([
        ...Object.keys(prevShared ?? {}),
        ...Object.keys(nextShared),
      ]);
      for (const k of keys) {
        if (JSON.stringify(prevShared?.[k]) !== JSON.stringify(nextShared[k])) {
          changedStateKeys.push(k);
        }
      }
      changedStateKeys.sort();
    }
    const ctxChanged =
      this.env.baseContext !== next.baseContext || themeChanged || localeChanged;
    this.env = {
      ...next,
      navigationState: next.navigationState ?? this.env.navigationState,
      sharedState: next.sharedState ?? this.env.sharedState,
    };
    for (const entry of this.pool.values()) {
      const slot = entry.value;
      if (themeChanged) {
        slot.channel?.pushTheme(next.themeSnapshot);
      }
      if (ctxChanged) {
        slot.channel?.pushContext(this.buildSlotContext(slot));
      }
      if (windowChromeTopChanged && slot.lastInsets) {
        slot.channel?.pushInsets(
          slot.lastInsets,
          undefined,
          next.windowChromeTop,
        );
      }
      if (navStateChanged && next.navigationState) {
        slot.channel?.pushNavigationState(next.navigationState);
      }
      if (changedStateKeys.length > 0 && nextShared) {
        slot.channel?.pushSharedState(nextShared, changedStateKeys);
      }
    }
  }

  dispose(): void {
    this.pool.clear();
    this.snapshotCache = null;
    this.listeners.clear();
  }
}

export interface SandboxRuntimeContextValue {
  manager: SandboxPoolManager;
  uiModules: SyncedUiModule[];
  host?: L2HostAdapter;
}

export const SandboxPoolContext = createContext<SandboxRuntimeContextValue | null>(null);

export function useSandboxPool(): SandboxRuntimeContextValue | null {
  return useContext(SandboxPoolContext);
}
