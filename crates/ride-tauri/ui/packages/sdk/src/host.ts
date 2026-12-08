import { Channel, invoke } from '@tauri-apps/api/core';
import {
  isCapabilityAllowed,
  parseModuleTarget,
  requiredCapability,
  type TopicBroker,
} from './sandbox';
import type {
  BootStatus,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  MediaProxyInfo,
  PickedFileMeta,
  PlatformName,
  PrefsSnapshot,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
  SystemInsets,
} from './types';

export const L2_ESM_WRAPPER_HTML = '__ride_l2_esm__.html';

export function isTauriEnvironment(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export function detectPlatform(): PlatformName {
  if (typeof navigator === 'undefined') return 'macos';
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes('android')) return 'android';
  if (ua.includes('iphone') || ua.includes('ipad') || ua.includes('ipod')) return 'ios';
  if (ua.includes('windows')) return 'windows';
  if (ua.includes('linux')) return 'linux';
  return 'macos';
}

function useHttpsCustomScheme(platform: PlatformName = detectPlatform()): boolean {
  return platform === 'windows' || platform === 'android';
}

let activeMediaProxy: MediaProxyInfo | null = null;

export function setMediaStreamProxy(info: MediaProxyInfo | null): void {
  activeMediaProxy = info;
}

export function getMediaStreamProxy(): MediaProxyInfo | null {
  return activeMediaProxy;
}

export function mediaAssetUrl(
  scope: string,
  handleOrUrl: string,
  platform: PlatformName = detectPlatform(),
): string {
  if (
    handleOrUrl.startsWith('data:') ||
    handleOrUrl.startsWith('http://') ||
    handleOrUrl.startsWith('https://') ||
    handleOrUrl.startsWith('blob:') ||
    handleOrUrl.startsWith('ride-media://')
  ) {
    return handleOrUrl;
  }
  const cleanRel = handleOrUrl.startsWith('asset:')
    ? handleOrUrl.slice('asset:'.length).replace(/^\/+/, '')
    : handleOrUrl.replace(/^\/+/, '');
  if (platform === 'linux' && activeMediaProxy) {
    const base = activeMediaProxy.base_url.replace(/\/+$/, '');
    return `${base}/${encodeURIComponent(scope)}/${cleanRel}?token=${encodeURIComponent(activeMediaProxy.token)}`;
  }
  if (useHttpsCustomScheme(platform)) {
    return `https://ride-media.localhost/${encodeURIComponent(scope)}/${cleanRel}`;
  }
  return `ride-media://${encodeURIComponent(scope)}/${cleanRel}`;
}

export function modAssetUrl(
  bundle: string,
  moduleName: string,
  entryRelPath: string,
  platform: PlatformName = detectPlatform(),
): string {
  const cleanRel = entryRelPath.replace(/^\/+/, '');
  const b = encodeURIComponent(bundle);
  const m = encodeURIComponent(moduleName);
  if (useHttpsCustomScheme(platform)) {
    return `https://ride-mod.localhost/${b}/${m}/${cleanRel}`;
  }
  return `ride-mod://${b}/${m}/${cleanRel}`;
}

export function entryRelToAssets(assets: string, entry: string): string {
  const normAssets = assets.replace(/^\/+|\/+$/g, '');
  const normEntry = entry.replace(/^\/+/, '');
  if (normAssets && normEntry.startsWith(`${normAssets}/`)) {
    return normEntry.slice(normAssets.length + 1);
  }
  return normEntry;
}

export function resolveL2ModuleEntry(
  mod: SyncedUiModule,
  platform: PlatformName = detectPlatform(),
): {
  iframeSrc: string;
  entryRelPath?: string;
  entryUrl?: string;
} {
  const isDev = Boolean((import.meta as { env?: { DEV?: boolean } }).env?.DEV);
  const rel = entryRelToAssets(mod.ui.assets, mod.ui.entry);
  if (mod.ui.mode === 'esm') {
    const iframeSrc = modAssetUrl(mod.bundle, mod.module, L2_ESM_WRAPPER_HTML, platform);
    const entryUrl = isDev && mod.ui.dev_url ? mod.ui.dev_url : modAssetUrl(mod.bundle, mod.module, rel, platform);
    return {
      iframeSrc,
      entryRelPath: rel,
      entryUrl,
    };
  }
  if (isDev && mod.ui.dev_url) {
    return { iframeSrc: mod.ui.dev_url };
  }
  return {
    iframeSrc: modAssetUrl(mod.bundle, mod.module, rel, platform),
  };
}

const decoder = new TextDecoder();

export function decodeHostEventPayload<Frame = HostEventFrame>(
  payload: ArrayBuffer | Uint8Array | string | Frame,
): Frame {
  if (typeof payload === 'string') {
    return JSON.parse(payload) as Frame;
  }
  if (payload instanceof ArrayBuffer) {
    return JSON.parse(decoder.decode(new Uint8Array(payload))) as Frame;
  }
  if (payload instanceof Uint8Array) {
    return JSON.parse(decoder.decode(payload)) as Frame;
  }
  return payload;
}

function encodeStorageValue(value: unknown): string {
  return value === undefined ? 'null' : JSON.stringify(value);
}

function decodeStorageValue<T>(raw: string | null): T | null {
  if (raw === null || raw === undefined) return null;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return raw as unknown as T;
  }
}

export const hostApi = {
  bootStatus: () => invoke<BootStatus>('boot_status'),
  bootStart: (url?: string | null, token?: string | null) =>
    invoke<BootStatus>('boot_start', { url: url ?? null, token: token ?? null }),
  declareMachine: (identifier: string) => invoke<void>('declare_machine', { identifier }),
  prefsLoad: () => invoke<PrefsSnapshot>('prefs_load'),
  prefsSave: (name: string, value: string) => invoke<void>('prefs_save', { name, value }),
  windowAction: (
    action: 'minimize' | 'toggle_maximize' | 'close' | 'toggle_fullscreen' | 'is_fullscreen',
  ) => invoke<boolean>('window_action', { action }),
  windowSetTheme: (theme: 'system' | 'light' | 'dark') =>
    invoke<void>('window_set_theme', { theme }),
  getSystemInsets: () => invoke<SystemInsets>('get_system_insets'),

  daemonList: () => invoke<PrefsSnapshot['daemons']>('daemon_list'),
  daemonProbe: (url: string, token?: string | null) =>
    invoke<void>('daemon_probe', { url, token: token ?? null }),
  daemonLogin: (url: string, secret: string) =>
    invoke<string>('daemon_login', { url, secret }),
  daemonConnect: (url?: string | null, token?: string | null) =>
    invoke<BootStatus>('daemon_connect', { url: url ?? null, token: token ?? null }),
  daemonSwitch: (url: string, secret?: string | null) =>
    invoke<BootStatus>('daemon_switch', { url, secret: secret ?? null }),
  daemonReconnect: () => invoke<void>('daemon_reconnect'),
  daemonRemember: (url: string, token?: string | null) =>
    invoke<PrefsSnapshot['daemons']>('daemon_remember', { url, token: token ?? null }),
  daemonForget: (url: string) => invoke<PrefsSnapshot['daemons']>('daemon_forget', { url }),
  daemonUrl: (raw: string) => invoke<string>('daemon_url', { raw }),
  daemonIsLoopback: (url: string) => invoke<boolean>('daemon_is_loopback', { url }),
  daemonToken: (url: string) => invoke<string | null>('daemon_token', { url }),

  seedBundledAssets: (assetDir: string) => invoke<void>('seed_bundled_assets', { assetDir }),
  syncBundles: async (onProgress: (state: BundleSyncState) => void) => {
    const channel = new Channel<BundleSyncState>();
    channel.onmessage = onProgress;
    return invoke<boolean>('sync_bundles', { onProgress: channel });
  },
  bundlesList: () => invoke<BundleView[]>('bundles_list'),
  uiModulesList: () => invoke<SyncedUiModule[]>('ui_modules_list'),
  bundleInstallBytes: (bytes: Uint8Array, approve: string[] = []) =>
    invoke<BundleReport>('bundle_install_bytes', { bytes: Array.from(bytes), approve }),
  bundleInstallPath: (path: string, approve: string[] = []) =>
    invoke<BundleReport>('bundle_install_path', { path, approve }),
  bundleInstallUrl: (spec: string, approve: string[] = []) =>
    invoke<BundleReport>('bundle_install_url', { spec, approve }),
  bundleUpgrade: (name: string, approve: string[] = []) =>
    invoke<BundleReport>('bundle_upgrade', { name, approve }),
  bundleSetEnabled: (name: string, enabled: boolean, approve: string[] = []) =>
    invoke<BundleReport>('bundle_set_enabled', { name, enabled, approve }),
  bundleRemove: (name: string, purge = false) =>
    invoke<unknown>('bundle_remove', { name, purge }),
  bundleVersion: () => invoke<{ client: unknown; daemon: unknown }>('bundle_version'),

  subscribeHostEvents: async <Frame = HostEventFrame>(onFrame: (frame: Frame) => void) => {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (raw) => {
      onFrame(decodeHostEventPayload<Frame>(raw));
    };
    await invoke<void>('subscribe_host_events', { onEvent: channel });
  },

  moduleExtHttp: <Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    method: string,
    path: string,
    query: Record<string, string> = {},
    body?: unknown,
  ) =>
    invoke<ExtHttpReply<Res>>('module_ext_http', {
      callerBundle,
      callerModule,
      targetBundle,
      targetModule,
      method,
      path,
      query,
      body,
    }),
  moduleRpc: <Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    request: unknown,
    channel?: string | null,
  ) =>
    invoke<Res>('module_rpc', {
      callerBundle,
      callerModule,
      targetBundle,
      targetModule,
      channel: channel ?? null,
      request,
    }),

  moduleStorageGet: (bundle: string, module: string, key: string) =>
    invoke<string | null>('module_storage_get', { bundle, module, key }),
  moduleStorageSet: (bundle: string, module: string, key: string, value: string) =>
    invoke<void>('module_storage_set', { bundle, module, key, value }),
  moduleStorageRemove: (bundle: string, module: string, key: string) =>
    invoke<void>('module_storage_remove', { bundle, module, key }),
  moduleStorageKeys: (bundle: string, module: string) =>
    invoke<string[]>('module_storage_keys', { bundle, module }),

  uploadMediaBytes: (scope: string, bytes: Uint8Array) =>
    invoke<string>('upload_media_bytes', { scope, bytes: Array.from(bytes) }),
  uploadMediaPath: (scope: string, path: string) =>
    invoke<string>('upload_media_path', { scope, path }),
  mediaStreamInfo: () => invoke<MediaProxyInfo | null>('media_stream_info'),
  mediaSize: (scope: string, path: string) =>
    invoke<[number, number] | null>('media_size', { scope, path }),
  mediaPath: (scope: string, path: string) =>
    invoke<string>('media_path', { scope, path }),
  mediaOk: (path: string) => invoke<boolean>('media_ok', { path }),
};

export interface HostStorageAdapter {
  get: (bundle: string, module: string, key: string) => Promise<string | null>;
  set: (bundle: string, module: string, key: string, value: string) => Promise<void>;
  remove: (bundle: string, module: string, key: string) => Promise<void>;
  keys: (bundle: string, module: string) => Promise<string[]>;
}

export function createHostModuleSdk(opts: {
  moduleId: string;
  bundleId: string;
  capabilities?: string[];
  sharedContextTopics?: string[];
  moduleExtHttp?: <Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ) => Promise<ExtHttpReply<Res>>;
  moduleRpc?: <Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    request: unknown,
    channel?: string | null,
  ) => Promise<Res>;
  storage?: HostStorageAdapter;
  topicBroker?: TopicBroker;
  getContext: () => Promise<RideModuleContext>;
  subscribeContext: (cb: (ctx: RideModuleContext) => void) => () => void;
  getThemeSnapshot: () => RideThemeSnapshot;
  onThemeChange: (cb: (snapshot: RideThemeSnapshot) => void) => () => void;
  navigateApp: (route: string) => Promise<void>;
  navigateModule?: (
    bundle: string,
    module: string,
    path: string,
    params: Record<string, unknown>,
  ) => Promise<void>;
  goBack?: () => Promise<void>;
  toast: (message: string, severity?: 'info' | 'success' | 'warning' | 'error') => void;
  openUrl?: (url: string) => Promise<void>;
  pickFiles?: (opts?: { multiple?: boolean; accept?: string[] }) => Promise<PickedFileMeta[]>;
  getSafeAreaInsets?: () => { top: number; right: number; bottom: number; left: number };
  platform: PlatformName;
  locale: string;
}): RideModuleSdk {
  let subPath = '/';
  const doModuleExtHttp = opts.moduleExtHttp ?? hostApi.moduleExtHttp;
  const doModuleRpc = opts.moduleRpc ?? hostApi.moduleRpc;
  const storageAdapter: HostStorageAdapter = opts.storage ?? {
    get: hostApi.moduleStorageGet,
    set: hostApi.moduleStorageSet,
    remove: hostApi.moduleStorageRemove,
    keys: hostApi.moduleStorageKeys,
  };
  const allowed = opts.capabilities ? new Set(opts.capabilities) : null;
  const caller = {
    bundle: opts.bundleId,
    module: opts.moduleId,
    sharedContextTopics: opts.sharedContextTopics,
  };

  const assertCapability = (kind: string, payload?: unknown) => {
    if (!allowed) return;
    if (!isCapabilityAllowed(allowed, kind, payload, caller)) {
      const missing = requiredCapability(kind, payload, caller) ?? kind;
      throw new Error(`capability denied (${missing}) for module ${opts.moduleId}`);
    }
  };

  return {
    ext: {
      http: async (req) => {
        assertCapability('ext:http', req);
        const target = parseModuleTarget(req, caller);
        const targetBundle = target.bundle ?? opts.bundleId;
        const targetModule = target.module === 'self' ? opts.moduleId : target.module;
        return doModuleExtHttp(
          opts.bundleId,
          opts.moduleId,
          targetBundle,
          targetModule,
          req.method,
          req.path,
          req.query ?? {},
          req.body,
        );
      },
    },
    rpc: {
      call: async (req) => {
        assertCapability('module:rpc', req);
        const target = parseModuleTarget(req, caller);
        const targetBundle = target.bundle ?? opts.bundleId;
        const targetModule = target.module === 'self' ? opts.moduleId : target.module;
        return doModuleRpc(
          opts.bundleId,
          opts.moduleId,
          targetBundle,
          targetModule,
          req.request,
          req.channel ?? null,
        );
      },
    },
    storage: {
      get: async <T = unknown>(key: string) => {
        assertCapability('storage:get', { key });
        const raw = await storageAdapter.get(opts.bundleId, opts.moduleId, key);
        return decodeStorageValue<T>(raw);
      },
      set: async (key, value) => {
        assertCapability('storage:set', { key });
        await storageAdapter.set(
          opts.bundleId,
          opts.moduleId,
          key,
          encodeStorageValue(value),
        );
      },
      remove: async (key) => {
        assertCapability('storage:remove', { key });
        await storageAdapter.remove(opts.bundleId, opts.moduleId, key);
      },
      keys: async () => {
        assertCapability('storage:keys', {});
        return storageAdapter.keys(opts.bundleId, opts.moduleId);
      },
    },
    topics: {
      get: async <T = unknown>(topic: string) => {
        assertCapability('topics:get', { topic });
        return opts.topicBroker?.get(topic) as T | undefined;
      },
      publish: async (topic, value) => {
        assertCapability('topics:publish', { topic });
        opts.topicBroker?.publish(topic, value);
      },
      subscribe: <T = unknown>(topic: string, cb: (value: T) => void) => {
        assertCapability('topics:subscribe', { topic });
        if (!opts.topicBroker) return () => {};
        return opts.topicBroker.subscribe(topic, (_t, val) => cb(val as T));
      },
    },
    context: {
      get: async () => {
        assertCapability('context:get');
        return opts.getContext();
      },
      subscribe: opts.subscribeContext,
    },
    theme: {
      getSnapshot: opts.getThemeSnapshot,
      onChange: opts.onThemeChange,
    },
    navigation: {
      getSubPath: () => subPath,
      pushSubPath: (next) => {
        subPath = next;
      },
      navigateApp: async (route) => {
        assertCapability('navigation:navigateApp', { targetRoute: route });
        return opts.navigateApp(route);
      },
      navigateModule: async (bundle, module, path = '/', params = {}) => {
        assertCapability('navigation:navigateModule', { bundle, module, path, params });
        if (opts.navigateModule) {
          return opts.navigateModule(bundle, module, path, params);
        }
        const clean = path.startsWith('/') ? path : `/${path}`;
        const encoded = `/m/${encodeURIComponent(bundle)}/${encodeURIComponent(module)}${clean === '/' ? '' : clean}`;
        return opts.navigateApp(encoded);
      },
      goBack: async () => {
        assertCapability('navigation:goBack');
        if (opts.goBack) {
          return opts.goBack();
        }
        if (typeof window !== 'undefined') window.history.back();
      },
    },
    ui: {
      toast: (message, severity) => {
        assertCapability('ui:toast', { message, severity });
        opts.toast(message, severity);
      },
      copyText: async (text) => {
        assertCapability('ui:copyText', { text });
        if (typeof navigator !== 'undefined' && navigator.clipboard) {
          await navigator.clipboard.writeText(text);
        }
      },
      openUrl: async (url) => {
        assertCapability('ui:openUrl', { url });
        if (opts.openUrl) {
          return opts.openUrl(url);
        }
        if (typeof window !== 'undefined') window.open(url, '_blank', 'noopener,noreferrer');
      },
      pickFiles: async (pickOpts) => {
        assertCapability('ui:pickFiles', pickOpts);
        return opts.pickFiles ? opts.pickFiles(pickOpts) : [];
      },
    },
    layout: {
      getSafeAreaInsets:
        opts.getSafeAreaInsets ?? (() => ({ top: 0, right: 0, bottom: 0, left: 0 })),
      getPlatform: () => opts.platform,
      getLocale: () => opts.locale,
    },
  };
}
