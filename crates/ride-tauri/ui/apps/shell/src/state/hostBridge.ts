import {
  createAndroidEntryHostBridge,
  isAndroidEntryEnvironment,
  type OpenEntryWindowOptions,
} from './androidEntryBridge';
import { hostApi, isTauriEnvironment } from './hostApi';
import type {
  AboutReport,
  AppUpdateCheckResult,
  AppUpdateInstallOutcome,
  AppUpdateProgressEvent,
  BatchInstallReport,
  BootStatus,
  ClusterResourceSnapshot,
  ModuleReport,
  ModuleSyncState,
  ModuleView,
  CandidateCatalogSnapshot,
  CandidateSourceView,
  CentralPrefsSnapshot,
  CentralStatusMap,
  HostEventFrame,
  HostFailure,
  PendingApprovalRequest,
  PermissionDecision,
  PermissionEnsureMode,
  PermissionEnsureResponse,
  RemoteModulePreview,
  RuntimeApprovalDecision,
  SharedStateMap,
  SyncedUiModule,
  UpdateChannel,
} from './hostTypes';

export interface HostBridge {
  stateLoad(): Promise<SharedStateMap>;
  statePatch(patch: Record<string, unknown>): Promise<SharedStateMap>;
  centralsLoad(): Promise<CentralPrefsSnapshot>;
  bootStatus(): Promise<BootStatus>;
  bootRetry?(): Promise<BootStatus>;
  centralSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  centralForget(url: string): Promise<CentralPrefsSnapshot['centrals']>;
  moduleInstallUrl(spec: string, approve?: string[]): Promise<ModuleReport>;
  moduleInstallBatch?(specs: string[]): Promise<BatchInstallReport>;
  moduleInspectRemote?(spec: string): Promise<RemoteModulePreview>;
  moduleInstallBytes(bytes: Uint8Array, approve?: string[]): Promise<ModuleReport>;
  moduleInstallPath?(path: string, approve?: string[]): Promise<ModuleReport>;
  moduleSetEnabled(id: string, enabled: boolean, approve?: string[]): Promise<ModuleReport>;
  moduleRemove?(id: string, purge?: boolean): Promise<unknown>;
  moduleVersion?(): Promise<{ peer: unknown; central: unknown }>;
  aboutInfo?(): Promise<AboutReport>;
  appUpdateCheck?(channel?: UpdateChannel | null): Promise<AppUpdateCheckResult>;
  appUpdateInstall?(
    channel: UpdateChannel | null,
    onProgress: (event: AppUpdateProgressEvent) => void,
  ): Promise<AppUpdateInstallOutcome>;
  installAndroidApk?(
    apkPath: string,
  ): 'started' | 'permission_required' | { error: string } | null;
  subscribeResourceStats?(
    targetUrl: string | null,
    onSnapshot: (snapshot: ClusterResourceSnapshot) => void,
  ): Promise<number>;
  unsubscribeResourceStats?(streamId?: number): Promise<void>;
  permissionsPending?(): Promise<PendingApprovalRequest[]>;
  permissionResolve?(requestId: string, decision: RuntimeApprovalDecision): Promise<boolean>;
  permissionSetGrant?(
    packageId: string,
    permission: string,
    decision: PermissionDecision,
  ): Promise<ModuleReport>;
  permissionEnsure?(
    packageId: string,
    permission: string,
    opts?: { mode?: PermissionEnsureMode; detail?: string; guide?: boolean },
  ): Promise<PermissionEnsureResponse>;
  modulesList(): Promise<ModuleView[]>;
  candidateList?(): Promise<CandidateCatalogSnapshot>;
  candidateSubscribe?(reference: string): Promise<CandidateSourceView>;
  candidateUnsubscribe?(reference: string): Promise<{ removed?: string }>;
  candidateSetEnabled?(reference: string, enabled: boolean): Promise<CandidateSourceView>;
  candidateRefresh?(reference?: string | null): Promise<CandidateCatalogSnapshot>;
  candidateUpgrade?(refresh?: boolean): Promise<BatchInstallReport>;
  uiModulesList?(): Promise<SyncedUiModule[]>;
  moduleWebTarget?(id: string): Promise<SyncedUiModule | null>;
  syncModules(): Promise<ModuleSyncState>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  subscribeCentralStatuses?(onUpdate: (statuses: CentralStatusMap) => void): Promise<void>;
  openEntryWindow?(opts: OpenEntryWindowOptions): Promise<boolean>;
  pickModuleArchive(): Promise<{ path?: string; bytes?: Uint8Array } | null>;
}

const DEFAULT_CENTRALS: CentralPrefsSnapshot = {
  centrals: [],
  current: '',
  token: '',
};

function createBrowserDevStub(): HostBridge {
  const unavailable = (url?: string | null): BootStatus => ({
    ready: false,
    connection_ready: false,
    ui_module_count: 0,
    url: url ?? '',
    module_sync: { phase: 'error', message: 'Tauri runtime unavailable' },
  });
  let state: SharedStateMap = { theme: 'system', locale: 'system' };
  return {
    stateLoad: async () => ({ ...state }),
    statePatch: async (patch) => {
      const next = { ...state };
      for (const [k, v] of Object.entries(patch)) {
        if (v === null) delete next[k];
        else next[k] = v;
      }
      state = next;
      return { ...state };
    },
    centralsLoad: async () => ({ ...DEFAULT_CENTRALS }),
    bootStatus: async () => unavailable(),
    bootRetry: async () => unavailable(),
    centralSwitch: async (url) => unavailable(url),
    centralForget: async () => [],
    moduleInstallUrl: async (id) => ({ id, version: '0.0.0', enabled: false }),
    moduleInstallBytes: async () => ({ id: '', version: '0.0.0', enabled: false }),
    moduleSetEnabled: async (id, enabled) => ({ id, version: '0.0.0', enabled }),
    permissionsPending: async () => [],
    permissionResolve: async () => false,
    permissionSetGrant: async (packageId) => ({
      id: packageId,
      version: '0.0.0',
      enabled: false,
    }),
    permissionEnsure: async (packageId, permission) => ({
      granted: false,
      status: 'needs_settings',
      permission,
      decision: null,
      default_permission: 'reject',
      settings_route: `/central/modules/${encodeURIComponent(packageId)}?permission=${encodeURIComponent(permission)}`,
    }),
    modulesList: async () => [],
    aboutInfo: async () => ({
      app_license: 'MIT OR Apache-2.0',
      peer: {
        version: '0.0.0',
        protocol: '0.1.2',
        git_sha: 'dev',
        build_time: '',
      },
      sources: [],
      license_groups: [],
      license_texts: {},
      total_dependencies: 0,
      warnings: [{ source: 'host/tauri', message: 'Tauri runtime unavailable' }],
    }),
    uiModulesList: async () => [],
    moduleWebTarget: async () => null,
    syncModules: async () => ({ phase: 'error', message: 'Tauri runtime unavailable' }),
    subscribeHostEvents: async () => {},
    pickModuleArchive: async () => null,
  };
}

export function getDefaultHostBridge(): HostBridge {
  if (isAndroidEntryEnvironment()) {
    return createAndroidEntryHostBridge();
  }
  return isTauriEnvironment() ? hostApi : createBrowserDevStub();
}

export function asHostFailure(err: unknown): HostFailure {
  if (typeof err === 'object' && err !== null && 'code' in err && 'message' in err) {
    return err as HostFailure;
  }
  if (err instanceof Error) {
    return { code: 'internal', message: err.message };
  }
  return { code: 'internal', message: String(err) };
}
