import { open } from '@tauri-apps/plugin-dialog';
import { hostApi, isTauriEnvironment } from '@ride/sdk';
import type {
  BootStatus,
  BundleCatalogConfig,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  HostFailure,
  MediaProxyInfo,
  ModuleApprovalMap,
  ModuleStreamEvent,
  PickedFileMeta,
  PrefsSnapshot,
  RemoteBundlePreview,
  SyncedUiModule,
} from '@ride/sdk';

export interface HostBridge {
  prefsLoad(): Promise<PrefsSnapshot>;
  prefsSave(name: string, value: string): Promise<void>;
  bootStart(url?: string | null, token?: string | null): Promise<BootStatus>;
  daemonSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  daemonReconnect?(): Promise<void>;
  daemonForget(url: string): Promise<PrefsSnapshot['daemons']>;
  bundleInstallUrl(spec: string, approve?: ModuleApprovalMap): Promise<BundleReport>;
  bundleInspectRemote?(spec: string): Promise<RemoteBundlePreview>;
  bundleInstallBytes(bytes: Uint8Array, approve?: ModuleApprovalMap): Promise<BundleReport>;
  bundleInstallPath?(path: string, approve?: ModuleApprovalMap): Promise<BundleReport>;
  bundleUpgrade?(name: string, approve?: ModuleApprovalMap): Promise<BundleReport>;
  bundleRollback?(name: string): Promise<BundleReport>;
  bundleGc?(): Promise<{ kept_blobs: number; removed_blobs: number; freed_bytes: number }>;
  bundleSetEnabled(name: string, enabled: boolean, approve?: ModuleApprovalMap): Promise<BundleReport>;
  bundleSetModuleEnabled?(
    name: string,
    module: string,
    enabled: boolean,
    approve?: string[],
  ): Promise<BundleReport>;
  bundleRemove?(name: string, purge?: boolean): Promise<unknown>;
  bundleVersion?(): Promise<{ client: unknown; daemon: unknown }>;
  bundleCatalog?(): Promise<BundleCatalogConfig>;
  bundlesList(): Promise<BundleView[]>;
  uiModulesList?(): Promise<SyncedUiModule[]>;
  syncBundles(): Promise<BundleSyncState>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  pickBundleArchive(): Promise<{ path?: string; bytes?: Uint8Array } | null>;
  pickFiles?(opts?: { multiple?: boolean; accept?: string[] }): Promise<PickedFileMeta[]>;

  moduleExtHttp?<Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ): Promise<ExtHttpReply<Res>>;
  moduleRpc?<Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    request: unknown,
    channel?: string | null,
  ): Promise<Res>;
  moduleStreamSubscribe?<T = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    channel: string,
    onEvent: (event: ModuleStreamEvent<T>) => void,
    filter?: unknown,
  ): Promise<string>;
  moduleStreamUnsubscribe?(streamId: string): Promise<boolean>;

  moduleStorageGet?(bundle: string, module: string, key: string): Promise<string | null>;
  moduleStorageSet?(bundle: string, module: string, key: string, value: string): Promise<void>;
  moduleStorageRemove?(bundle: string, module: string, key: string): Promise<void>;
  moduleStorageKeys?(bundle: string, module: string): Promise<string[]>;

  uploadMediaPath?(
    scope: string,
    path: string,
    bundle?: string,
    module?: string,
  ): Promise<string>;
  mediaSize?(
    scope: string,
    path: string,
    bundle?: string,
    module?: string,
  ): Promise<[number, number] | null>;
  mediaStreamInfo?(): Promise<MediaProxyInfo | null>;
}

const DEFAULT_PREFS: PrefsSnapshot = {
  theme: 'system',
  locale: 'system',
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
    bundle_sync: { phase: 'error', message: 'Tauri runtime unavailable' },
  });
  return {
    prefsLoad: async () => ({ ...DEFAULT_PREFS }),
    prefsSave: async () => {},
    bootStart: async (url) => unavailable(url),
    daemonSwitch: async (url) => unavailable(url),
    daemonForget: async () => [],
    bundleInstallUrl: async (name) => ({ name, version: '0.0.0', enabled: false, pending: {} }),
    bundleInstallBytes: async () => ({ name: '', version: '0.0.0', enabled: false, pending: {} }),
    bundleSetEnabled: async (name, enabled) => ({ name, version: '0.0.0', enabled, pending: {} }),
    bundleSetModuleEnabled: async (name, _module, enabled) => ({
      name,
      version: '0.0.0',
      enabled,
      pending: {},
    }),
    bundlesList: async () => [],
    bundleCatalog: async () => ({ aliases: {} }),
    uiModulesList: async () => [],
    syncBundles: async () => ({ phase: 'error', message: 'Tauri runtime unavailable' }),
    subscribeHostEvents: async () => {},
    pickBundleArchive: async () => null,
  };
}

export function createTauriBridge(): HostBridge {
  return {
    prefsLoad: () => hostApi.prefsLoad(),
    prefsSave: (name, value) => hostApi.prefsSave(name, value),
    bootStart: (url, token) => hostApi.bootStart(url, token),
    daemonSwitch: (url, secret) => hostApi.daemonSwitch(url, secret),
    daemonReconnect: () => hostApi.daemonReconnect(),
    daemonForget: (url) => hostApi.daemonForget(url),
    bundleInstallUrl: (spec, approve) => hostApi.bundleInstallUrl(spec, approve),
    bundleInspectRemote: (spec) => hostApi.bundleInspectRemote(spec),
    bundleInstallBytes: (bytes, approve) => hostApi.bundleInstallBytes(bytes, approve),
    bundleInstallPath: (path, approve) => hostApi.bundleInstallPath(path, approve),
    bundleUpgrade: (name, approve) => hostApi.bundleUpgrade(name, approve),
    bundleRollback: (name) => hostApi.bundleRollback(name),
    bundleGc: () => hostApi.bundleGc(),
    bundleSetEnabled: (name, enabled, approve) => hostApi.bundleSetEnabled(name, enabled, approve),
    bundleSetModuleEnabled: (name, module, enabled, approve) =>
      hostApi.bundleSetModuleEnabled(name, module, enabled, approve),
    bundleRemove: (name, purge) => hostApi.bundleRemove(name, purge),
    bundleVersion: () => hostApi.bundleVersion(),
    bundleCatalog: () => hostApi.bundleCatalog(),
    bundlesList: () => hostApi.bundlesList(),
    uiModulesList: () => hostApi.uiModulesList(),
    syncBundles: () => hostApi.syncBundles(() => {}),
    subscribeHostEvents: (onFrame) => hostApi.subscribeHostEvents<HostEventFrame>(onFrame),
    async pickBundleArchive() {
      const selected = await open({
        multiple: false,
        filters: [{ name: 'Ride OCI Bundle', extensions: ['tar', 'gz'] }],
      });
      if (!selected || Array.isArray(selected)) return null;
      return { path: selected };
    },
    async pickFiles(opts) {
      const extensions = opts?.accept
        ?.map((a) => a.trim().replace(/^\./, ''))
        .filter((a) => a && !a.includes('/'));
      const selected = await open({
        multiple: Boolean(opts?.multiple),
        filters:
          extensions && extensions.length > 0 ? [{ name: 'Files', extensions }] : undefined,
      });
      if (!selected) return [];
      const paths = Array.isArray(selected) ? selected : [selected];
      return paths.map((p) => ({
        path: p,
        name: p.split(/[/\\]/).pop() || p,
      }));
    },
    moduleExtHttp: (
      callerBundle,
      callerModule,
      targetBundle,
      targetModule,
      method,
      path,
      query = {},
      body,
    ) =>
      hostApi.moduleExtHttp(
        callerBundle,
        callerModule,
        targetBundle,
        targetModule,
        method,
        path,
        query,
        body,
      ),
    moduleRpc: (callerBundle, callerModule, targetBundle, targetModule, request, channel) =>
      hostApi.moduleRpc(callerBundle, callerModule, targetBundle, targetModule, request, channel),
    moduleStreamSubscribe: (
      callerBundle,
      callerModule,
      targetBundle,
      targetModule,
      channel,
      onEvent,
      filter,
    ) =>
      hostApi.moduleStreamSubscribe(
        callerBundle,
        callerModule,
        targetBundle,
        targetModule,
        channel,
        onEvent,
        filter,
      ),
    moduleStreamUnsubscribe: (streamId) => hostApi.moduleStreamUnsubscribe(streamId),
    moduleStorageGet: (bundle, mod, key) => hostApi.moduleStorageGet(bundle, mod, key),
    moduleStorageSet: (bundle, mod, key, value) =>
      hostApi.moduleStorageSet(bundle, mod, key, value),
    moduleStorageRemove: (bundle, mod, key) => hostApi.moduleStorageRemove(bundle, mod, key),
    moduleStorageKeys: (bundle, mod) => hostApi.moduleStorageKeys(bundle, mod),
    uploadMediaPath: (scope, path, bundle, module) =>
      hostApi.uploadMediaPath(scope, path, bundle, module),
    mediaSize: (scope, path, bundle, module) => hostApi.mediaSize(scope, path, bundle, module),
    mediaStreamInfo: () => hostApi.mediaStreamInfo(),
  };
}

export function getDefaultHostBridge(): HostBridge {
  return isTauriEnvironment() ? createTauriBridge() : createBrowserDevStub();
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
