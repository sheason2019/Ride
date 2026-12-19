import { open } from '@tauri-apps/plugin-dialog';
import type { ExtHttpReply, MediaProxyInfo, ModuleStreamEvent } from '@ride/sdk';
import {
  hostApi,
  isTauriEnvironment,
  type BootStatus,
  type BundleCatalogConfig,
  type BundleReport,
  type BundleSyncState,
  type BundleView,
  type HostEventFrame,
  type HostFailure,
  type PrefsSnapshot,
  type RemoteBundlePreview,
  type SyncedUiModule,
} from './hostApi';

export interface HostBridge {
  prefsLoad(): Promise<PrefsSnapshot>;
  prefsSave(name: string, value: string): Promise<void>;
  bootStatus(): Promise<BootStatus>;
  bootRetry?(): Promise<BootStatus>;
  daemonSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  daemonReconnect?(): Promise<void>;
  daemonForget(url: string): Promise<PrefsSnapshot['daemons']>;
  bundleInstallUrl(spec: string, approve?: string[]): Promise<BundleReport>;
  bundleInspectRemote?(spec: string): Promise<RemoteBundlePreview>;
  bundleInstallBytes(bytes: Uint8Array, approve?: string[]): Promise<BundleReport>;
  bundleInstallPath?(path: string, approve?: string[]): Promise<BundleReport>;
  bundleUpgrade?(id: string, approve?: string[]): Promise<BundleReport>;
  bundleRollback?(id: string): Promise<BundleReport>;
  bundleGc?(): Promise<{ kept_blobs: number; removed_blobs: number; freed_bytes: number }>;
  bundleSetEnabled(id: string, enabled: boolean, approve?: string[]): Promise<BundleReport>;
  bundleRemove?(id: string, purge?: boolean): Promise<unknown>;
  bundleVersion?(): Promise<{ client: unknown; daemon: unknown }>;
  bundleCatalog?(): Promise<BundleCatalogConfig>;
  bundlesList(): Promise<BundleView[]>;
  uiModulesList?(): Promise<SyncedUiModule[]>;
  syncBundles(): Promise<BundleSyncState>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  pickBundleArchive(): Promise<{ path?: string; bytes?: Uint8Array } | null>;

  moduleExtHttp?<Res = unknown>(
    caller: string,
    target: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ): Promise<ExtHttpReply<Res>>;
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
    bootStatus: async () => unavailable(),
    bootRetry: async () => unavailable(),
    daemonSwitch: async (url) => unavailable(url),
    daemonForget: async () => [],
    bundleInstallUrl: async (id) => ({ id, version: '0.0.0', enabled: false, pending: [] }),
    bundleInstallBytes: async () => ({ id: '', version: '0.0.0', enabled: false, pending: [] }),
    bundleSetEnabled: async (id, enabled) => ({ id, version: '0.0.0', enabled, pending: [] }),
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
    bootStatus: () => hostApi.bootStatus(),
    bootRetry: () => hostApi.bootRetry(),
    daemonSwitch: (url, secret) => hostApi.daemonSwitch(url, secret),
    daemonReconnect: () => hostApi.daemonReconnect(),
    daemonForget: (url) => hostApi.daemonForget(url),
    bundleInstallUrl: (spec, approve) => hostApi.bundleInstallUrl(spec, approve),
    bundleInspectRemote: (spec) => hostApi.bundleInspectRemote(spec),
    bundleInstallBytes: (bytes, approve) => hostApi.bundleInstallBytes(bytes, approve),
    bundleInstallPath: (path, approve) => hostApi.bundleInstallPath(path, approve),
    bundleUpgrade: (id, approve) => hostApi.bundleUpgrade(id, approve),
    bundleRollback: (id) => hostApi.bundleRollback(id),
    bundleGc: () => hostApi.bundleGc(),
    bundleSetEnabled: (id, enabled, approve) => hostApi.bundleSetEnabled(id, enabled, approve),
    bundleRemove: (id, purge) => hostApi.bundleRemove(id, purge),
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
    moduleExtHttp: (
      caller,
      target,
      method,
      path,
      query = {},
      body,
    ) =>
      hostApi.moduleExtHttp(
        caller,
        target,
        method,
        path,
        query,
        body,
      ),
    moduleRpc: (caller, target, request, channel) =>
      hostApi.moduleRpc(caller, target, request, channel),
    moduleStreamSubscribe: (
      caller,
      target,
      channel,
      onEvent,
      filter,
    ) =>
      hostApi.moduleStreamSubscribe(
        caller,
        target,
        channel,
        onEvent,
        filter,
      ),
    moduleStreamUnsubscribe: (streamId) => hostApi.moduleStreamUnsubscribe(streamId),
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
