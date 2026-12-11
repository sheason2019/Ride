import { createContext, useContext } from 'react';
import {
  resolveL2ModuleEntry,
  SandboxLruPool,
  TopicBroker,
  type HostSlotAdapter,
  type MediaProxyInfo,
  type ModuleStreamEvent,
  type PlatformName,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxChannelHandle,
  type SandboxShortcutEvent,
  type SyncedUiModule,
  type SystemInsets,
} from '@ride/sdk';

export interface SandboxSlot {
  key: string;
  scope: string;
  mountSeq: number;
  mod: SyncedUiModule;
  src: string;
  entryRelPath?: string;
  entryUrl?: string;
  subPath: string;
  routeParams: Record<string, unknown>;
  channel: SandboxChannelHandle | null;
  lastInsets?: SystemInsets;
}

export interface SandboxEnvironmentState {
  themeSnapshot: RideThemeSnapshot;
  locale: string;
  baseContext: RideModuleContext;
  platform: PlatformName;
  /** Host floating FAB-row height pushed to guests as chromeTop. */
  chromeTop?: number;
}

export function dispatchWindowShortcut(shortcut: SandboxShortcutEvent): void {
  if (typeof window === 'undefined') return;
  window.dispatchEvent(
    new KeyboardEvent('keydown', {
      key: shortcut.key,
      code: shortcut.code,
      metaKey: shortcut.metaKey,
      ctrlKey: shortcut.ctrlKey,
      shiftKey: shortcut.shiftKey,
      altKey: shortcut.altKey,
      bubbles: true,
      cancelable: true,
    }),
  );
}

export class SandboxPoolManager {
  private pool: SandboxLruPool<SandboxSlot>;
  readonly topicBroker = new TopicBroker();
  private listeners = new Set<() => void>();
  private slotDisposedListeners = new Set<(slot: SandboxSlot) => void>();
  private mountCounter = 0;
  private snapshotCache = new Map<string, SandboxSlot[]>();
  private env: SandboxEnvironmentState;

  constructor(maxSize: number, initialEnv: SandboxEnvironmentState) {
    this.env = initialEnv;
    this.pool = new SandboxLruPool<SandboxSlot>(maxSize, (evicted) => {
      evicted.value.channel?.dispose();
      this.notifySlotDisposed(evicted.value);
    });
  }

  subscribe = (cb: () => void): (() => void) => {
    this.listeners.add(cb);
    return () => {
      this.listeners.delete(cb);
    };
  };

  private notify(): void {
    this.snapshotCache.clear();
    for (const cb of this.listeners) {
      cb();
    }
  }

  /** Fired when a slot leaves the pool (evict/replace/reconcile/clear) or its
   *  iframe channel is torn down for a reload, so owners can drop per-slot
   *  declarations (e.g. the main top bar) instead of showing stale actions. */
  onSlotDisposed = (cb: (slot: SandboxSlot) => void): (() => void) => {
    this.slotDisposedListeners.add(cb);
    return () => {
      this.slotDisposedListeners.delete(cb);
    };
  };

  notifySlotDisposed(slot: SandboxSlot): void {
    for (const cb of this.slotDisposedListeners) {
      cb(slot);
    }
  }

  getEnvironment(): SandboxEnvironmentState {
    return this.env;
  }

  getSlots(scope = '*'): SandboxSlot[] {
    const cached = this.snapshotCache.get(scope);
    if (cached) return cached;
    const all = this.pool
      .values()
      .map((entry) => entry.value)
      .filter((slot) => scope === '*' || slot.scope === scope)
      .sort((a, b) => a.mountSeq - b.mountSeq);
    this.snapshotCache.set(scope, all);
    return all;
  }

  setMaxSize(next: number): void {
    const evicted = this.pool.setMaxSize(next);
    if (evicted.length > 0) {
      this.notify();
    }
  }

  buildSlotContext(
    slot: Pick<SandboxSlot, 'mod' | 'subPath' | 'routeParams' | 'scope'>,
  ): RideModuleContext {
    return {
      ...this.env.baseContext,
      moduleIdentity: {
        bundle: slot.mod.bundle,
        module: slot.mod.module,
      },
      routePath: slot.subPath,
      routeParams: slot.routeParams,
      scope: slot.scope,
      theme: this.env.themeSnapshot.mode,
      locale: this.env.locale,
      nativeVibrancy: Boolean(this.env.themeSnapshot.nativeVibrancy),
      glassTier:
        this.env.themeSnapshot.glassTier ??
        (this.env.themeSnapshot.nativeVibrancy ? 'native-vibrancy' : undefined),
    };
  }

  activate(opts: {
    key: string;
    scope: string;
    mod: SyncedUiModule;
    subPath: string;
    routeParams?: Record<string, unknown>;
  }): SandboxSlot {
    const routeParams = opts.routeParams ?? {};
    const resolved = resolveL2ModuleEntry(opts.mod, this.env.platform);
    const existing = this.pool.get(opts.key);
    if (
      existing &&
      existing.value.src === resolved.iframeSrc &&
      existing.value.entryRelPath === resolved.entryRelPath &&
      existing.value.entryUrl === resolved.entryUrl &&
      existing.value.mod.version === opts.mod.version &&
      existing.value.mod.ui_sha256 === opts.mod.ui_sha256
    ) {
      const slot = existing.value;
      slot.mod = opts.mod;
      slot.subPath = opts.subPath;
      slot.routeParams = routeParams;
      this.pool.updateSubPath(opts.key, opts.subPath);
      slot.channel?.pushSubPath(opts.subPath);
      slot.channel?.pushContext(this.buildSlotContext(slot));
      return slot;
    }

    const slot: SandboxSlot = {
      key: opts.key,
      scope: opts.scope,
      mountSeq: ++this.mountCounter,
      mod: opts.mod,
      src: resolved.iframeSrc,
      entryRelPath: resolved.entryRelPath,
      entryUrl: resolved.entryUrl,
      subPath: opts.subPath,
      routeParams,
      channel: null,
    };
    this.pool.put(opts.key, slot, opts.subPath);
    this.notify();
    return slot;
  }

  reconcileModules(uiModules: SyncedUiModule[]): void {
    const active = new Map<string, SyncedUiModule>();
    for (const mod of uiModules) {
      active.set(`${mod.bundle}/${mod.module}`, mod);
    }
    const updatedSlots: SandboxSlot[] = [];
    const removed = this.pool.retain((entry) => {
      const slot = entry.value;
      const found = active.get(`${slot.mod.bundle}/${slot.mod.module}`);
      if (!found) return false;
      const codeUnchanged =
        found.version === slot.mod.version &&
        found.ui_sha256 === slot.mod.ui_sha256 &&
        found.ui.entry === slot.mod.ui.entry &&
        found.ui.mode === slot.mod.ui.mode &&
        found.ui.dev_url === slot.mod.ui.dev_url;
      if (!codeUnchanged) {
        return false;
      }
      const metaChanged =
        slot.mod.ui !== found.ui &&
        JSON.stringify([
          slot.mod.ui.routes,
          slot.mod.ui.slots,
          slot.mod.ui.capabilities,
          slot.mod.ui.shared_context_topics,
        ]) !==
          JSON.stringify([
            found.ui.routes,
            found.ui.slots,
            found.ui.capabilities,
            found.ui.shared_context_topics,
          ]);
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
    this.topicBroker.clear();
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
    const chromeTopChanged = this.env.chromeTop !== next.chromeTop;
    const ctxChanged =
      this.env.baseContext !== next.baseContext || themeChanged || localeChanged;
    this.env = next;
    for (const entry of this.pool.values()) {
      const slot = entry.value;
      if (themeChanged) {
        // Insets are not part of the theme snapshot: the guest SDK keeps
        // its pushed remaining values across theme pushes.
        slot.channel?.pushTheme(next.themeSnapshot);
      }
      if (localeChanged) {
        slot.channel?.pushLocale(next.locale);
      }
      if (ctxChanged) {
        slot.channel?.pushContext(this.buildSlotContext(slot));
      }
      if (chromeTopChanged && slot.lastInsets) {
        slot.channel?.pushInsets(slot.lastInsets, next.chromeTop);
      }
    }
  }

  dispose(): void {
    this.pool.clear();
    this.topicBroker.clear();
    this.snapshotCache.clear();
    this.listeners.clear();
    this.slotDisposedListeners.clear();
  }
}

export interface SandboxRuntimeContextValue {
  manager: SandboxPoolManager;
  uiModules: SyncedUiModule[];
  createSdkForModule: (
    moduleId: string,
    capabilities?: string[],
    bundleId?: string,
    sharedContextTopics?: string[],
    routePath?: string,
    routeParams?: Record<string, unknown>,
    scope?: string,
  ) => import('@ride/sdk').RideModuleSdk;
  moduleStreamSubscribe?: (
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    channel: string,
    onEvent: (event: ModuleStreamEvent) => void,
    filter?: unknown,
  ) => Promise<string>;
  moduleStreamUnsubscribe?: (streamId: string) => Promise<boolean>;
  slots?: HostSlotAdapter;
  media?: {
    uploadPath?: (scope: string, path: string, bundle?: string, module?: string) => Promise<string>;
    size?: (
      scope: string,
      path: string,
      bundle?: string,
      module?: string,
    ) => Promise<[number, number] | null>;
    streamInfo?: () => Promise<MediaProxyInfo | null>;
  };
  onPreviewImage?: (src: string, alt?: string) => void;
  onShortcut?: (shortcut: SandboxShortcutEvent) => void;
}

export const SandboxPoolContext = createContext<SandboxRuntimeContextValue | null>(null);

export function useSandboxPool(): SandboxRuntimeContextValue | null {
  return useContext(SandboxPoolContext);
}
