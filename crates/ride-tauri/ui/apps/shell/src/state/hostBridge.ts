import type { ModuleStreamEvent, SharedStateMap } from '@ride/sdk';
import { hostApi, isTauriEnvironment } from './hostApi';
import type {
  BatchInstallReport,
  BootStatus,
  ModuleReport,
  ModuleSyncState,
  ModuleView,
  CandidateCatalogSnapshot,
  CandidateSourceView,
  DaemonPrefsSnapshot,
  HostEventFrame,
  HostFailure,
  RemoteModulePreview,
  SyncedUiModule,
} from './hostTypes';

export interface HostBridge {
  stateLoad(): Promise<SharedStateMap>;
  statePatch(patch: Record<string, unknown>, caller?: string | null): Promise<SharedStateMap>;
  daemonsLoad(): Promise<DaemonPrefsSnapshot>;
  bootStatus(): Promise<BootStatus>;
  bootRetry?(): Promise<BootStatus>;
  daemonSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  daemonReconnect?(): Promise<void>;
  daemonForget(url: string): Promise<DaemonPrefsSnapshot['daemons']>;
  moduleInstallUrl(spec: string, approve?: string[]): Promise<ModuleReport>;
  moduleInstallBatch?(specs: string[]): Promise<BatchInstallReport>;
  moduleInspectRemote?(spec: string): Promise<RemoteModulePreview>;
  moduleInstallBytes(bytes: Uint8Array, approve?: string[]): Promise<ModuleReport>;
  moduleInstallPath?(path: string, approve?: string[]): Promise<ModuleReport>;
  moduleRollback?(id: string): Promise<ModuleReport>;
  moduleSetEnabled(id: string, enabled: boolean, approve?: string[]): Promise<ModuleReport>;
  moduleRemove?(id: string, purge?: boolean): Promise<unknown>;
  moduleVersion?(): Promise<{ client: unknown; daemon: unknown }>;
  modulesList(): Promise<ModuleView[]>;
  candidateList?(): Promise<CandidateCatalogSnapshot>;
  candidateSubscribe?(reference: string): Promise<CandidateSourceView>;
  candidateUnsubscribe?(reference: string): Promise<{ removed?: string }>;
  candidateSetEnabled?(reference: string, enabled: boolean): Promise<CandidateSourceView>;
  candidateRefresh?(reference?: string | null): Promise<CandidateCatalogSnapshot>;
  candidateUpgrade?(refresh?: boolean): Promise<BatchInstallReport>;
  uiModulesList?(): Promise<SyncedUiModule[]>;
  syncModules(): Promise<ModuleSyncState>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  pickModuleArchive(): Promise<{ path?: string; bytes?: Uint8Array } | null>;

  moduleRpc?<Res = unknown>(
    caller: string,
    target: string,
    request: unknown,
    channel?: string | null,
  ): Promise<Res>;
  moduleStreamSubscribe?<T = unknown>(
    caller: string,
    target: string,
    channel: string,
    onEvent: (event: ModuleStreamEvent<T>) => void,
    filter?: unknown,
  ): Promise<string>;
  moduleStreamUnsubscribe?(streamId: string): Promise<boolean>;

  mediaResolveUrl?(scope: string, path: string): Promise<string>;
}

const DEFAULT_DAEMONS: DaemonPrefsSnapshot = {
  daemons: [],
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
    daemonsLoad: async () => ({ ...DEFAULT_DAEMONS }),
    bootStatus: async () => unavailable(),
    bootRetry: async () => unavailable(),
    daemonSwitch: async (url) => unavailable(url),
    daemonForget: async () => [],
    moduleInstallUrl: async (id) => ({ id, version: '0.0.0', enabled: false, pending: [] }),
    moduleInstallBytes: async () => ({ id: '', version: '0.0.0', enabled: false, pending: [] }),
    moduleSetEnabled: async (id, enabled) => ({ id, version: '0.0.0', enabled, pending: [] }),
    modulesList: async () => [],
    uiModulesList: async () => [],
    syncModules: async () => ({ phase: 'error', message: 'Tauri runtime unavailable' }),
    subscribeHostEvents: async () => {},
    pickModuleArchive: async () => null,
  };
}

export function getDefaultHostBridge(): HostBridge {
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
