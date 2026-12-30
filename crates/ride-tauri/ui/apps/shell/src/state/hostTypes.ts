export type SharedStateMap = Record<string, unknown>;

export interface HostFailure {
  code: string;
  message: string;
  detail?: string | null;
}

export interface CentralEntry {
  url: string;
  token: string;
  last_used: string;
}

export interface CentralPrefsSnapshot {
  centrals: CentralEntry[];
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
  module_sync: ModuleSyncState;
  ui_modules?: SyncedUiModule[];
  modules?: ModuleView[] | null;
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

export type ModuleSyncState =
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

export type ModuleSourceInfo =
  | { kind: 'binary' }
  | {
      kind: 'oci';
      reference: string;
      digest: string;
      config_digest: string;
      metadata_digest?: string;
    };

export type PermissionDecision = 'allow' | 'ask' | 'deny';

export type RuntimeApprovalDecision =
  | 'allow_once'
  | 'allow_always'
  | 'deny_once'
  | 'deny_always';

export type DefaultPermission = 'allow' | 'approve' | 'reject';

export type OperationMode =
  | 'request'
  | 'request_stream'
  | 'gather'
  | 'publish'
  | 'liveliness'
  | 'virtual';

export interface PermissionDefinitionView {
  id: string;
  provider: string;
  description?: string;
  default_permission: DefaultPermission;
  allow_list?: string[];
  mode: OperationMode;
}

export interface PermissionGrantView {
  permission: string;
  provider: string;
  description: string;
  reason?: string;
  default_permission: DefaultPermission;
  in_allow_list?: boolean;
  optional?: boolean;
  decision?: PermissionDecision | null;
}

export type PermissionEnsureMode = 'check' | 'ensure';
export type PermissionEnsureStatus =
  | 'granted'
  | 'promptable'
  | 'denied'
  | 'needs_settings'
  | 'undeclared';

export interface PermissionEnsureResponse {
  granted: boolean;
  status: PermissionEnsureStatus;
  permission: string;
  decision?: PermissionDecision | null;
  default_permission: DefaultPermission;
  settings_route: string;
}

export interface PermissionGuideNotice {
  caller: string;
  permission: string;
  description: string;
  reason?: string;
  detail?: string | null;
  settings_route: string;
  created_at_ms: number;
}

export interface PendingApprovalRequest {
  request_id: string;
  caller: string;
  provider: string;
  permission: string;
  description: string;
  reason?: string;
  detail?: string | null;
  call_chain?: string[];
  channel?: string | null;
  created_at_ms: number;
  expires_at_ms: number;
}

export interface ModuleView {
  id: string;
  storage_key: string;
  version: string;
  protocol?: string;
  shells?: Record<string, string>;
  /** Whether the module package is currently running (not disabled). */
  enabled: boolean;
  /** Whether the user switched this module package off. */
  disabled?: boolean;
  /** `true` when explicitly installed by the user; `false` when installed as a dependency. */
  explicit?: boolean;
  defined_permissions?: PermissionDefinitionView[];
  required_permissions?: PermissionGrantView[];
  has_wasm?: boolean;
  has_assets?: boolean;
  essential: boolean;
  order: number;
  source: ModuleSourceInfo | unknown;
  installed_at: string;
  warnings?: string[];
  last_error: string | null;
}

export interface ModuleResourceStats {
  id: string;
  active: boolean;
  uptime_ms: number;
  wasm_memory_bytes: number;
  wasm_memory_peak_bytes: number;
  wasm_table_elements: number;
  memory_grow_failures: number;
  cpu_time_us: number;
  poll_count: number;
  max_poll_us: number;
  bus_rx_msgs: number;
  bus_rx_bytes: number;
  bus_tx_msgs: number;
  bus_tx_bytes: number;
  active_deliveries: number;
  active_subscriptions: number;
  http_in_requests: number;
  http_out_requests: number;
  process_spawns: number;
  process_active: number;
  process_stdio_bytes: number;
  sandbox_disk_bytes: number;
  code_disk_bytes: number;
}

export interface ProcessResourceStats {
  pid: number;
  memory_bytes: number;
  memory_peak_bytes: number;
  cpu_time_us: number;
  thread_count: number;
  shell_memory_bytes: number;
  shell_cpu_time_us: number;
  shell_process_count: number;
}

export interface NodeResourceSnapshot {
  role: ModuleHostRole;
  captured_at_ms: number;
  process?: ProcessResourceStats | null;
  modules: ModuleResourceStats[];
}

export interface ClusterResourceSnapshot {
  is_remote: boolean;
  central_url: string;
  captured_at_ms: number;
  central?: NodeResourceSnapshot | null;
  central_error?: string | null;
  local: NodeResourceSnapshot;
}

export interface ModuleReport {
  id: string;
  version: string;
  installed?: boolean;
  enabled: boolean;
  warnings?: string[];
  last_error?: string | null;
}

export interface BatchInstallItem {
  spec: string;
  report?: ModuleReport | null;
  error?: string | null;
}

export interface BatchInstallReport {
  results: BatchInstallItem[];
  succeeded: number;
  failed: number;
}

export type CandidateInstallStatus =
  | 'not_installed'
  | 'installed'
  | 'update_available'
  | 'incompatible';

export interface CandidateSourceView {
  reference: string;
  enabled: boolean;
  name: string;
  description?: string;
  updated_at?: string | null;
  digest?: string | null;
  fetched_at?: string | null;
  module_count: number;
  last_error?: string | null;
}

export interface CandidateModuleView {
  id: string;
  reference: string;
  name: string;
  summary?: string;
  version: string;
  protocol: string;
  shells?: Record<string, string>;
  category?: string | null;
  tags?: string[];
  permissions?: string[];
  provides_channels?: string[];
  source_reference: string;
  source_name: string;
  status: CandidateInstallStatus;
  installed_version?: string | null;
}

export interface CandidateCatalogSnapshot {
  sources: CandidateSourceView[];
  modules: CandidateModuleView[];
}

export interface RemoteModulePreview {
  id: string;
  version: string;
  protocol: string;
  shells?: Record<string, string>;
  reference: string;
  digest: string;
  config_digest: string;
  permissions?: string[];
  provides_channels?: string[];
  defines?: PermissionDefinitionView[];
  total_layer_bytes: number;
  missing_layer_bytes: number;
  layer_count: number;
  missing_layer_count: number;
}

export type ModuleHostRole = 'peer' | 'central';

export interface SyncedUiModule {
  id: string;
  storage_key: string;
  version: string;
  ui_sha256?: string | null;
  origin_url: string;
  host_role: ModuleHostRole;
  title?: string | null;
  title_i18n?: Record<string, string>;
  order?: number;
}

export function resolveUiModuleTitle(
  mod: Pick<SyncedUiModule, 'id' | 'title' | 'title_i18n'>,
  locale?: string,
): string {
  const i18n = mod.title_i18n;
  const trimmed = locale?.trim() ?? '';
  if (i18n && trimmed) {
    const exactDirect = i18n[trimmed]?.trim();
    if (exactDirect) return exactDirect;
    const lowered = trimmed.toLowerCase();
    const base = lowered.split(/[-_]/)[0];
    let baseMatch = '';
    for (const [key, rawValue] of Object.entries(i18n)) {
      const value = rawValue?.trim();
      if (!value) continue;
      const k = key.trim().toLowerCase();
      if (k === lowered) return value;
      if (base && k === base && !baseMatch) {
        baseMatch = value;
      }
    }
    if (baseMatch) return baseMatch;
  }
  const fallback = mod.title?.trim();
  return fallback || mod.id;
}

export type SyncReason = 'initial_connect' | 'reconnect' | 'hot_reload' | 'manual';

export interface ModulesUpdatedEvent {
  generation: number;
  reason: SyncReason;
  changed_modules: string[];
  ui_modules: SyncedUiModule[];
  warning?: string | null;
}

export type CentralPresence = 'checking' | 'online' | 'auth_required' | 'offline';
export type CentralStatusMap = Record<string, CentralPresence>;

export type HostEventFrame =
  | { type: 'shared_state'; data: SharedStateUpdatePayload }
  | { type: 'modules'; data: ModuleView[] | null }
  | { type: 'pending_permissions'; data: PendingApprovalRequest[] }
  | { type: 'permission_guide'; data: PermissionGuideNotice }
  | { type: 'module_sync'; data: ModuleSyncState }
  | { type: 'connection_state'; data: ConnectionState }
  | { type: 'ui_modules'; data: SyncedUiModule[] }
  | { type: 'modules_updated'; data: ModulesUpdatedEvent }
  | { type: 'error'; error: HostFailure }
  | { type: 'stream_end'; reason: string };

export interface BuildInfoSnapshot {
  version: string;
  protocol: string;
  git_sha: string;
  build_time: string;
}

export interface CentralAboutInfo {
  url: string;
  is_remote: boolean;
  version?: string;
  protocol?: string;
  git_sha?: string;
  build_time?: string;
}

export interface AboutSourceSummary {
  id: string;
  kind: 'host' | 'module';
  version?: string;
  license?: string;
  dependency_count: number;
}

export interface AboutGatherWarning {
  source: string;
  message: string;
}

export interface AggregatedDependency {
  name: string;
  version?: string;
  license: string;
  ecosystems?: string[];
  repository?: string;
  authors?: string;
  notices?: string[];
  used_by: string[];
}

export interface LicenseGroup {
  license: string;
  spdx_ids: string[];
  dependencies: AggregatedDependency[];
}

export interface AboutReport {
  app_license: string;
  peer: BuildInfoSnapshot;
  central?: CentralAboutInfo;
  sources: AboutSourceSummary[];
  license_groups: LicenseGroup[];
  license_texts?: Record<string, string>;
  total_dependencies: number;
  warnings?: AboutGatherWarning[];
}

export type UpdateChannel = 'stable' | 'beta';

export type AppUpdateStatus = 'up_to_date' | 'update_available' | 'unsupported_platform';

export interface AppUpdateCheckResult {
  status: AppUpdateStatus;
  channel: UpdateChannel;
  current_version: string;
  version?: string | null;
  notes?: string | null;
  pub_date?: string | null;
  download_url?: string | null;
  release_page_url: string;
  can_install_in_app: boolean;
}

export type AppUpdateProgressEvent =
  | { phase: 'downloading'; bytes_done: number; bytes_total?: number | null }
  | { phase: 'verifying' }
  | { phase: 'installing' }
  | { phase: 'restarting' }
  | { phase: 'apk_ready'; apk_path: string };

export type AppUpdateInstallOutcome =
  | { status: 'restarting' }
  | { status: 'apk_ready'; apk_path: string }
  | { status: 'up_to_date' }
  | { status: 'android_installer_started' }
  | { status: 'android_permission_required'; apk_path: string };

