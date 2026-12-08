import { open } from '@tauri-apps/plugin-dialog';
import { hostApi, isTauriEnvironment } from '@ride/sdk';
import type {
  BootStatus,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  HostFailure,
  MediaProxyInfo,
  ModuleStreamEvent,
  PickedFileMeta,
  PrefsSnapshot,
  SyncedUiModule,
} from '@ride/sdk';

export interface HostBridge {
  prefsLoad(): Promise<PrefsSnapshot>;
  prefsSave(name: string, value: string): Promise<void>;
  bootStart(url?: string | null, token?: string | null): Promise<BootStatus>;
  daemonSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  daemonReconnect?(): Promise<void>;
  daemonForget(url: string): Promise<PrefsSnapshot['daemons']>;
  bundleInstallUrl(spec: string, approve?: string[]): Promise<BundleReport>;
  bundleInstallBytes(bytes: Uint8Array, approve?: string[]): Promise<BundleReport>;
  bundleInstallPath?(path: string, approve?: string[]): Promise<BundleReport>;
  bundleUpgrade?(name: string, approve?: string[]): Promise<BundleReport>;
  bundleSetEnabled(name: string, enabled: boolean, approve?: string[]): Promise<BundleReport>;
  bundleRemove?(name: string, purge?: boolean): Promise<unknown>;
  bundleVersion?(): Promise<{ client: unknown; daemon: unknown }>;
  bundlesList(): Promise<BundleView[]>;
  uiModulesList?(): Promise<SyncedUiModule[]>;
  syncBundles(): Promise<BundleSyncState>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  pickBundleZip(): Promise<{ path?: string; bytes?: Uint8Array } | null>;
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
  sidebar: 'shown',
  sidebar_mode: '',
  theme: 'system',
  locale: 'system',
  daemons: [],
  current: '',
  token: '',
};

export function createBrowserFallbackBridge(): HostBridge {
  let prefs = { ...DEFAULT_PREFS };
  const moduleStores = new Map<string, Map<string, string>>();
  const getStore = (bundle: string, mod: string) => {
    const scope = `${bundle}/${mod}`;
    let map = moduleStores.get(scope);
    if (!map) {
      map = new Map<string, string>();
      moduleStores.set(scope, map);
    }
    return map;
  };
  return {
    async prefsLoad() {
      return { ...prefs };
    },
    async prefsSave(name, value) {
      if (name === 'theme' && (value === 'system' || value === 'light' || value === 'dark')) {
        prefs = { ...prefs, theme: value };
      } else if (name === 'locale' && (value === 'system' || value === 'en' || value === 'zh')) {
        prefs = { ...prefs, locale: value };
      } else if (name === 'sidebar') {
        prefs = { ...prefs, sidebar: value };
      }
    },
    async bootStart(url) {
      return {
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: url ?? 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'ready',
          module_count: 0,
          client_module_count: 0,
          ui_module_count: 0,
        },
      };
    },
    async daemonSwitch(url) {
      const clean = url.trim();
      if (clean) {
        prefs = {
          ...prefs,
          current: clean,
          daemons: [
            { url: clean, token: '', last_used: new Date().toISOString() },
            ...prefs.daemons.filter((d) => d.url !== clean),
          ].slice(0, 10),
        };
      } else {
        prefs = { ...prefs, current: '' };
      }
      return {
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: clean || 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'ready',
          module_count: 1,
          client_module_count: 0,
          ui_module_count: 0,
        },
      };
    },
    async daemonForget(url) {
      prefs = {
        ...prefs,
        daemons: prefs.daemons.filter((d) => d.url !== url),
      };
      return prefs.daemons;
    },
    async daemonReconnect() {},
    async bundleInstallUrl(spec) {
      return { name: spec, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleInstallBytes() {
      return { name: 'local-bundle', version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleUpgrade(name) {
      return { name, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleSetEnabled(name, enabled) {
      return { name, version: '0.1.0', enabled, pending: [] };
    },
    async bundleRemove() {
      return {};
    },
    async bundleVersion() {
      return { client: { version: '0.1.0' }, daemon: null };
    },
    async bundlesList() {
      return [];
    },
    async uiModulesList() {
      return [];
    },
    async syncBundles() {
      return {
        phase: 'ready',
        module_count: 0,
        client_module_count: 0,
        ui_module_count: 0,
      };
    },
    async subscribeHostEvents() {},
    async pickBundleZip() {
      return null;
    },
    async pickFiles() {
      return [];
    },
    async moduleExtHttp() {
      return { status: 404, headers: {}, body: {} as never };
    },
    async moduleRpc() {
      return null as never;
    },
    async moduleStreamSubscribe() {
      return 'noop-stream';
    },
    async moduleStreamUnsubscribe() {
      return false;
    },
    async moduleStorageGet(bundle, mod, key) {
      return getStore(bundle, mod).get(key) ?? null;
    },
    async moduleStorageSet(bundle, mod, key, value) {
      getStore(bundle, mod).set(key, value);
    },
    async moduleStorageRemove(bundle, mod, key) {
      getStore(bundle, mod).delete(key);
    },
    async moduleStorageKeys(bundle, mod) {
      return Array.from(getStore(bundle, mod).keys());
    },
    async uploadMediaPath() {
      return 'asset:uploads/sample.png';
    },
    async mediaSize() {
      return null;
    },
    async mediaStreamInfo() {
      return null;
    },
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
    bundleInstallBytes: (bytes, approve) => hostApi.bundleInstallBytes(bytes, approve),
    bundleInstallPath: (path, approve) => hostApi.bundleInstallPath(path, approve),
    bundleUpgrade: (name, approve) => hostApi.bundleUpgrade(name, approve),
    bundleSetEnabled: (name, enabled, approve) => hostApi.bundleSetEnabled(name, enabled, approve),
    bundleRemove: (name, purge) => hostApi.bundleRemove(name, purge),
    bundleVersion: () => hostApi.bundleVersion(),
    bundlesList: () => hostApi.bundlesList(),
    uiModulesList: () => hostApi.uiModulesList(),
    syncBundles: () => hostApi.syncBundles(() => {}),
    subscribeHostEvents: (onFrame) => hostApi.subscribeHostEvents<HostEventFrame>(onFrame),
    async pickBundleZip() {
      const selected = await open({
        multiple: false,
        filters: [{ name: 'Ride Bundle', extensions: ['zip'] }],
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
  return isTauriEnvironment() ? createTauriBridge() : createBrowserFallbackBridge();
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
