import type { GlassTier, ResolvedThemeMode, ThemePreference } from '@ride/tokens';

export type { GlassTier } from '@ride/tokens';

export interface HostFailure {
  code: string;
  message: string;
  status?: number | null;
  detail?: string | null;
}

export interface DaemonEntry {
  url: string;
  token: string;
  last_used: string;
}

export type LocalePreference = 'system' | 'en' | 'zh';

export interface PrefsSnapshot {
  theme: ThemePreference | '';
  locale: LocalePreference | '';
  daemons: DaemonEntry[];
  current: string;
  token: string;
}

export interface BootStatus {
  ready: boolean;
  connection_ready?: boolean;
  ui_module_count?: number;
  url: string;
  bundle_sync: BundleSyncState;
  ui_modules?: SyncedUiModule[];
  bundles?: BundleView[] | null;
  error?: HostFailure | null;
}

export type ConnectionState =
  | { phase: 'disconnected' }
  | { phase: 'connecting' }
  | { phase: 'syncing' }
  | {
      phase: 'connected';
      module_count: number;
      ui_module_count?: number;
    }
  | { phase: 'error'; message: string };

export interface MediaProxyInfo {
  base_url: string;
  token: string;
}

export interface SystemInsets {
  top: number;
  right: number;
  bottom: number;
  left: number;
  ime: number;
}

export type BundleSyncState =
  | { phase: 'connecting' }
  | { phase: 'fetching_manifest' }
  | {
      phase: 'downloading';
      completed: number;
      total: number;
      current: string;
      bytes_done: number;
      bytes_total: number;
    }
  | {
      phase: 'mounting';
      completed: number;
      total: number;
      current: string;
    }
  | {
      phase: 'ready';
      module_count: number;
      ui_module_count?: number;
    }
  | {
      phase: 'error';
      message: string;
    };

export type PackageDependency =
  | {
      interface: string;
      version: string;
      default_impl?: string | null;
      optional?: boolean;
    }
  | {
      package: string;
      version?: string | null;
      optional?: boolean;
    };

export interface BundleView {
  id: string;
  storage_key: string;
  version: string;
  /** Whether the module package is currently running (not disabled and no pending approvals). */
  enabled: boolean;
  /** Whether the user switched this module package off. */
  disabled?: boolean;
  /** `true` when explicitly installed by the user; `false` when installed as a dependency. */
  explicit?: boolean;
  is_meta?: boolean;
  provides?: string[];
  dependencies?: PackageDependency[];
  declared_permissions?: string[];
  approved_permissions?: string[];
  pending_permissions?: string[];
  has_wasm?: boolean;
  has_assets?: boolean;
  essential: boolean;
  order: number;
  source: unknown;
  installed_at: string;
  last_error: string | null;
}

export interface BundleReport {
  id: string;
  version: string;
  installed?: boolean;
  enabled: boolean;
  pending?: string[];
  warnings?: string[];
  last_error?: string | null;
}

export interface RemoteBundlePreview {
  id: string;
  version: string;
  protocol: string;
  reference: string;
  digest: string;
  config_digest: string;
  provides?: string[];
  permissions?: string[];
  is_meta?: boolean;
  total_layer_bytes: number;
  missing_layer_bytes: number;
  layer_count: number;
  missing_layer_count: number;
  signed: boolean;
}

export interface GcReport {
  kept_blobs: number;
  removed_blobs: number;
  freed_bytes: number;
}

export interface BundleCatalogConfig {
  aliases: Record<string, string>;
}

export type ModuleUiTrust = 'trusted' | 'sandboxed';
export type ModuleUiMode = 'esm' | 'iframe';
export type ModuleUiPlacement =
  | 'sidebar'
  | 'agent_action'
  | 'settings_tab'
  | 'slot'
  | 'hidden';

export interface ModuleUiRoute {
  path: string;
  title: string;
  title_i18n?: Record<string, string> | null;
  placement: ModuleUiPlacement;
  icon?: string | null;
  order?: number;
  is_default?: boolean;
}

export interface ModuleUiSlot {
  slot_id: string;
  title: string;
  title_i18n?: Record<string, string> | null;
  icon?: string | null;
  route: string;
  order?: number;
}

export interface SlotEntry {
  id: string;
  slot_id: string;
  title: string;
  title_i18n?: Record<string, string> | null;
  icon?: string | null;
  route: string;
  order: number;
}

export interface ModuleUiManifest {
  trust: ModuleUiTrust;
  mode: ModuleUiMode;
  assets: string;
  entry: string;
  routes: ModuleUiRoute[];
  slots?: ModuleUiSlot[];
  shared_context_topics?: string[];
  capabilities: string[];
}

export interface SyncedUiModule {
  id: string;
  storage_key: string;
  version: string;
  provides?: string[];
  ui: ModuleUiManifest;
  ui_sha256?: string | null;
  cache_dir?: string | null;
}

export interface ModuleStreamEvent<T = unknown> {
  subscription_id: string;
  id: string;
  channel: string;
  payload: T;
}

export type SyncReason = 'initial_connect' | 'reconnect' | 'hot_reload' | 'manual';

export interface BundleModulesUpdatedEvent {
  generation: number;
  reason: SyncReason;
  changed_bundles: string[];
  ui_modules: SyncedUiModule[];
  warning?: string | null;
}

export type HostEventFrame =
  | { type: 'bundles'; data: BundleView[] | null }
  | { type: 'bundle_sync'; data: BundleSyncState }
  | { type: 'connection_state'; data: ConnectionState }
  | { type: 'ui_modules'; data: SyncedUiModule[] }
  | { type: 'bundle_modules_updated'; data: BundleModulesUpdatedEvent }
  | { type: 'error'; error: HostFailure }
  | { type: 'stream_end'; reason: string };

export interface ExtHttpReply<Res = unknown> {
  status: number;
  headers: Record<string, string>;
  body: Res;
}

export interface RideThemeSnapshot {
  mode: ResolvedThemeMode;
  nativeVibrancy?: boolean;
  /** Host-picked material tier; the snapshot tokens already reflect it. */
  glassTier?: GlassTier;
  tokens: Record<string, string>;
}

export interface RideModuleIdentity {
  id: string;
  storageKey?: string;
}

export interface RideModuleContext {
  daemonUrl: string;
  daemonConnected: boolean;
  moduleIdentity: RideModuleIdentity;
  routePath: string;
  routeParams: Record<string, unknown>;
  theme: ResolvedThemeMode;
  locale: string;
  nativeVibrancy: boolean;
  glassTier?: GlassTier;
  /** Host mount scope ('main', 'settings', 'slot-drawer:<slotId>', ...).
   *  Absent on direct (non-sandbox) mounts, which are main-scope semantics:
   *  only a non-main scope means the module renders embedded inside host
   *  chrome that already owns the top bar. */
  scope?: string;
}

export interface SandboxShortcutEvent {
  key: string;
  code: string;
  metaKey: boolean;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
}

export interface NavigationRouteItem {
  key: string;
  appPath: string;
  moduleId: string;
  path: string;
  title: string;
  titleI18n?: Record<string, string>;
  placement: 'sidebar' | 'settings_tab';
  icon?: string | null;
  order?: number;
  isDefault?: boolean;
}

export interface NavigationStateSnapshot {
  routes: NavigationRouteItem[];
  activeAppPath: string;
  activeNavKey: string | null;
  daemonLabel: string;
  daemonReady: boolean;
  connectionReady: boolean;
  pendingBundleCount: number;
}

export interface PreferencesSnapshot {
  theme: ThemePreference;
  locale: LocalePreference;
}

export interface PickedFileMeta {
  path: string;
  name: string;
}

export type PlatformName = 'macos' | 'windows' | 'linux' | 'ios' | 'android';

export interface RideModuleSdk {
  ext: {
    http<Res = unknown>(opts: {
      target?: string;
      method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
      path: string;
      query?: Record<string, string>;
      body?: unknown;
    }): Promise<ExtHttpReply<Res>>;
  };
  rpc: {
    call<Res = unknown>(opts: {
      target?: string;
      channel?: string | null;
      request: unknown;
    }): Promise<Res>;
  };
  stream?: {
    subscribe<T = unknown>(
      opts: {
        target?: string;
        channel: string;
        filter?: unknown;
      },
      cb: (event: ModuleStreamEvent<T>) => void,
    ): () => void;
  };
  slots?: {
    list(slotId: string): Promise<SlotEntry[]>;
    open(opts: {
      slotId: string;
      target?: string;
      route?: string;
      params?: Record<string, unknown>;
      title?: string;
    }): Promise<void>;
    close(slotId?: string): Promise<void>;
  };
  media?: {
    uploadPath(scope: string, path: string, target?: string): Promise<string>;
    size(scope: string, path: string, target?: string): Promise<[number, number] | null>;
    streamInfo(): Promise<MediaProxyInfo | null>;
  };
  storage: {
    get<T = unknown>(key: string): Promise<T | null>;
    set(key: string, value: unknown): Promise<void>;
    remove(key: string): Promise<void>;
    keys(): Promise<string[]>;
  };
  topics: {
    get<T = unknown>(topic: string): Promise<T | undefined>;
    publish(topic: string, value: unknown): Promise<void>;
    subscribe<T = unknown>(topic: string, cb: (value: T) => void): () => void;
  };
  context: {
    get(): Promise<RideModuleContext>;
    subscribe(cb: (ctx: RideModuleContext) => void): () => void;
  };
  theme: {
    getSnapshot(): RideThemeSnapshot;
    onChange(cb: (snapshot: RideThemeSnapshot) => void): () => void;
  };
  navigation: {
    getSubPath(): string;
    pushSubPath(subPath: string, opts?: { replace?: boolean }): void;
    subscribeSubPath?(cb: (subPath: string) => void): () => void;
    navigateApp(targetRoute: string): Promise<void>;
    navigateModule(
      target: string,
      path?: string,
      params?: Record<string, unknown>,
    ): Promise<void>;
    goBack(): Promise<void>;
    getState?(): Promise<NavigationStateSnapshot>;
    subscribeState?(cb: (state: NavigationStateSnapshot) => void): () => void;
    openCommandPalette?(): Promise<void>;
  };
  preferences?: {
    get(): Promise<PreferencesSnapshot>;
    setTheme(theme: ThemePreference): Promise<void>;
    setLocale(locale: LocalePreference): Promise<void>;
    subscribe(cb: (prefs: PreferencesSnapshot) => void): () => void;
  };
  ui: {
    toast(message: string, severity?: 'info' | 'success' | 'warning' | 'error'): void;
    copyText(text: string): Promise<void>;
    openUrl(url: string): Promise<void>;
    pickFiles(opts?: { multiple?: boolean; accept?: string[] }): Promise<PickedFileMeta[]>;
    previewImage?(src: string, alt?: string): Promise<void>;
  };
  layout: {
    /** Remaining system-bar/cutout insets for this module's box (already
     *  reduced by whatever the host chrome consumed), in CSS px. */
    getSafeAreaInsets(): { top: number; right: number; bottom: number; left: number };
    /** Remaining IME (keyboard) height in CSS px. */
    getKeyboardHeight(): number;
    /** Notifies on every remaining-inset change; invokes cb once immediately
     *  with the current value. Returns the unsubscribe function. */
    subscribeInsets(cb: (insets: SystemInsets) => void): () => void;
    getPlatform(): PlatformName;
    getLocale(): string;
  };
}
