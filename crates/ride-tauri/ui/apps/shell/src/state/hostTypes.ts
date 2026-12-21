import type { SharedStateMap } from '@ride/sdk';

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

export interface DaemonPrefsSnapshot {
  daemons: DaemonEntry[];
  current: string;
  token: string;
}

export interface SharedStateUpdatePayload {
  state: SharedStateMap;
  changed_keys: string[];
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

export type ModuleKind = 'static' | 'live';

export type BundleSourceInfo =
  | { kind: 'binary' }
  | {
      kind: 'oci';
      reference: string;
      digest: string;
      config_digest: string;
      metadata_digest?: string;
      last_good_digest?: string | null;
    }
  | {
      kind: 'live';
      url: string;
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
  module_kind?: ModuleKind;
  source: BundleSourceInfo | unknown;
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

export type ModuleUiPlacement = 'sidebar' | 'settings_tab' | 'hidden';

export interface ModuleUiRoute {
  path: string;
  title: string;
  title_i18n?: Record<string, string> | null;
  placement: ModuleUiPlacement;
  icon?: string | null;
  order?: number;
  is_default?: boolean;
}

export interface ModuleUiManifest {
  assets: string;
  entry: string;
  remote_url?: string | null;
  routes: ModuleUiRoute[];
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

export type SyncReason = 'initial_connect' | 'reconnect' | 'hot_reload' | 'manual';

export interface BundleModulesUpdatedEvent {
  generation: number;
  reason: SyncReason;
  changed_bundles: string[];
  ui_modules: SyncedUiModule[];
  warning?: string | null;
}

export type HostEventFrame =
  | { type: 'shared_state'; data: SharedStateUpdatePayload }
  | { type: 'bundles'; data: BundleView[] | null }
  | { type: 'bundle_sync'; data: BundleSyncState }
  | { type: 'connection_state'; data: ConnectionState }
  | { type: 'ui_modules'; data: SyncedUiModule[] }
  | { type: 'bundle_modules_updated'; data: BundleModulesUpdatedEvent }
  | { type: 'error'; error: HostFailure }
  | { type: 'stream_end'; reason: string };
