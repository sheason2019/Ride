import { Channel, invoke } from '@tauri-apps/api/core';
import {
  isCapabilityAllowed,
  parseModuleTarget,
  requiredCapability,
  type TopicBroker,
} from './sandbox';
import type {
  BootStatus,
  BundleCatalogConfig,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  MediaProxyInfo,
  ModuleStreamEvent,
  PickedFileMeta,
  PlatformName,
  PrefsSnapshot,
  RemoteBundlePreview,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SlotEntry,
  SyncedUiModule,
  SystemInsets,
  TopBarDeclaration,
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

function isHttpTauriLocalhostOrigin(origin: string): boolean {
  try {
    const parsed = new URL(origin);
    return parsed.protocol === 'http:' && parsed.hostname === 'tauri.localhost';
  } catch {
    return origin === 'http://tauri.localhost';
  }
}

function customSchemeBase(
  scheme: 'ride-mod' | 'ride-media',
  platform: PlatformName,
  pageOrigin?: string,
): string {
  if (platform !== 'windows' && platform !== 'android') {
    return `${scheme}://`;
  }
  const origin =
    pageOrigin ??
    (typeof window !== 'undefined' ? (window.location?.origin ?? '') : '');
  // Mirror lib.rs use_https_scheme: Android dev serves the hub over
  // http://tauri.localhost and Wry only intercepts http://<scheme>.localhost
  // there, while https://tauri.localhost (release/Windows) intercepts https.
  const protocol = isHttpTauriLocalhostOrigin(origin) ? 'http' : 'https';
  return `${protocol}://${scheme}.localhost/`;
}

let activeMediaProxy: MediaProxyInfo | null = null;

export function setMediaStreamProxy(info: MediaProxyInfo | null): void {
  activeMediaProxy = info;
}

export function mediaAssetUrl(
  scope: string,
  handleOrUrl: string,
  platform: PlatformName = detectPlatform(),
  proxyOverride?: MediaProxyInfo | null,
  pageOrigin?: string,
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
  const proxy = proxyOverride !== undefined ? proxyOverride : activeMediaProxy;
  if (platform === 'linux' && proxy) {
    const base = proxy.base_url.replace(/\/+$/, '');
    return `${base}/${encodeURIComponent(scope)}/${cleanRel}?token=${encodeURIComponent(proxy.token)}`;
  }
  return `${customSchemeBase('ride-media', platform, pageOrigin)}${encodeURIComponent(scope)}/${cleanRel}`;
}

export function modAssetUrl(
  bundle: string,
  moduleName: string,
  entryRelPath: string,
  platform: PlatformName = detectPlatform(),
  versionTag?: string | null,
  pageOrigin?: string,
): string {
  const cleanRel = entryRelPath.replace(/^\/+/, '');
  const b = encodeURIComponent(bundle);
  const m = encodeURIComponent(moduleName);
  const base = `${customSchemeBase('ride-mod', platform, pageOrigin)}${b}/${m}/${cleanRel}`;
  const v = versionTag?.trim();
  return v ? `${base}?v=${encodeURIComponent(v)}` : base;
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
  pageOrigin?: string,
): {
  iframeSrc: string;
  entryRelPath?: string;
  entryUrl?: string;
} {
  const rel = entryRelToAssets(mod.ui.assets, mod.ui.entry);
  const versionTag = mod.ui_sha256?.trim() || undefined;
  if (mod.ui.mode === 'esm') {
    const iframeSrc = modAssetUrl(
      mod.bundle,
      mod.module,
      L2_ESM_WRAPPER_HTML,
      platform,
      versionTag,
      pageOrigin,
    );
    const entryUrl = modAssetUrl(mod.bundle, mod.module, rel, platform, versionTag, pageOrigin);
    return {
      iframeSrc,
      entryRelPath: rel,
      entryUrl,
    };
  }
  return {
    iframeSrc: modAssetUrl(mod.bundle, mod.module, rel, platform, versionTag, pageOrigin),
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

  syncBundles: async (onProgress: (state: BundleSyncState) => void) => {
    const channel = new Channel<BundleSyncState>();
    channel.onmessage = onProgress;
    return invoke<BundleSyncState>('sync_bundles', { onProgress: channel });
  },
  bundlesList: () => invoke<BundleView[]>('bundles_list'),
  uiModulesList: () => invoke<SyncedUiModule[]>('ui_modules_list'),
  bundleInstallBytes: (bytes: Uint8Array, approve: import('./types').ModuleApprovalMap = {}) =>
    invoke<BundleReport>('bundle_install_bytes', { bytes: Array.from(bytes), approve }),
  bundleInstallPath: (path: string, approve: import('./types').ModuleApprovalMap = {}) =>
    invoke<BundleReport>('bundle_install_path', { path, approve }),
  bundleInspectRemote: (spec: string) =>
    invoke<RemoteBundlePreview>('bundle_inspect_remote', { spec }),
  bundleInstallUrl: (spec: string, approve: import('./types').ModuleApprovalMap = {}) =>
    invoke<BundleReport>('bundle_install_url', { spec, approve }),
  bundleUpgrade: (name: string, approve: import('./types').ModuleApprovalMap = {}) =>
    invoke<BundleReport>('bundle_upgrade', { name, approve }),
  bundleRollback: (name: string) =>
    invoke<BundleReport>('bundle_rollback', { name }),
  bundleGc: () => invoke<import('./types').GcReport>('bundle_gc'),
  bundleSetEnabled: (
    name: string,
    enabled: boolean,
    approve: import('./types').ModuleApprovalMap = {},
  ) => invoke<BundleReport>('bundle_set_enabled', { name, enabled, approve }),
  bundleSetModuleEnabled: (
    name: string,
    module: string,
    enabled: boolean,
    approve: string[] = [],
  ) => invoke<BundleReport>('bundle_set_module_enabled', { name, module, enabled, approve }),
  bundleRemove: (name: string, purge = false) =>
    invoke<unknown>('bundle_remove', { name, purge }),
  bundleVersion: () => invoke<{ client: unknown; daemon: unknown }>('bundle_version'),
  bundleCatalog: () => invoke<BundleCatalogConfig>('bundle_catalog'),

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
  moduleStreamSubscribe: async <T = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    channelName: string,
    onEvent: (event: ModuleStreamEvent<T>) => void,
    filter?: unknown,
  ): Promise<string> => {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (raw) => {
      onEvent(decodeHostEventPayload<ModuleStreamEvent<T>>(raw));
    };
    return invoke<string>('module_stream_subscribe', {
      callerBundle,
      callerModule,
      targetBundle,
      targetModule,
      channel: channelName,
      filter: filter ?? null,
      onEvent: channel,
    });
  },
  moduleStreamUnsubscribe: (streamId: string) =>
    invoke<boolean>('module_stream_unsubscribe', { streamId }),

  moduleStorageGet: (bundle: string, module: string, key: string) =>
    invoke<string | null>('module_storage_get', { bundle, module, key }),
  moduleStorageSet: (bundle: string, module: string, key: string, value: string) =>
    invoke<void>('module_storage_set', { bundle, module, key, value }),
  moduleStorageRemove: (bundle: string, module: string, key: string) =>
    invoke<void>('module_storage_remove', { bundle, module, key }),
  moduleStorageKeys: (bundle: string, module: string) =>
    invoke<string[]>('module_storage_keys', { bundle, module }),

  uploadMediaBytes: (scope: string, bytes: Uint8Array, bundle?: string, module?: string) =>
    invoke<string>('upload_media_bytes', {
      scope,
      bytes: Array.from(bytes),
      bundle: bundle ?? null,
      module: module ?? null,
    }),
  uploadMediaPath: (scope: string, path: string, bundle?: string, module?: string) =>
    invoke<string>('upload_media_path', {
      scope,
      path,
      bundle: bundle ?? null,
      module: module ?? null,
    }),
  mediaStreamInfo: () => invoke<MediaProxyInfo | null>('media_stream_info'),
  mediaSize: (scope: string, path: string, bundle?: string, module?: string) =>
    invoke<[number, number] | null>('media_size', {
      scope,
      path,
      bundle: bundle ?? null,
      module: module ?? null,
    }),
  mediaPath: (scope: string, path: string, bundle?: string, module?: string) =>
    invoke<string>('media_path', {
      scope,
      path,
      bundle: bundle ?? null,
      module: module ?? null,
    }),
  mediaOk: (path: string, bundle?: string, module?: string) =>
    invoke<boolean>('media_ok', {
      path,
      bundle: bundle ?? null,
      module: module ?? null,
    }),
};

export interface HostStorageAdapter {
  get: (bundle: string, module: string, key: string) => Promise<string | null>;
  set: (bundle: string, module: string, key: string, value: string) => Promise<void>;
  remove: (bundle: string, module: string, key: string) => Promise<void>;
  keys: (bundle: string, module: string) => Promise<string[]>;
}

export interface HostSlotAdapter {
  list: (slotId: string) => Promise<SlotEntry[]>;
  open: (opts: {
    slotId: string;
    bundle?: string;
    module?: string;
    route?: string;
    params?: Record<string, unknown>;
    title?: string;
  }) => Promise<void>;
  close: (slotId?: string) => Promise<void>;
}

export function createHostModuleSdk(opts: {
  moduleId: string;
  bundleId: string;
  /** Host mount scope; only absent/`main` may drive the shell top bar. */
  scope?: string;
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
  moduleStreamSubscribe?: <T = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    channel: string,
    onEvent: (event: ModuleStreamEvent<T>) => void,
    filter?: unknown,
  ) => Promise<string>;
  moduleStreamUnsubscribe?: (streamId: string) => Promise<boolean>;
  storage?: HostStorageAdapter;
  slots?: HostSlotAdapter;
  media?: {
    uploadPath?: (
      scope: string,
      path: string,
      bundle?: string,
      module?: string,
    ) => Promise<string>;
    size?: (
      scope: string,
      path: string,
      bundle?: string,
      module?: string,
    ) => Promise<[number, number] | null>;
    streamInfo?: () => Promise<MediaProxyInfo | null>;
  };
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
  previewImage?: (src: string, alt?: string) => Promise<void>;
  getSafeAreaInsets?: () => { top: number; right: number; bottom: number; left: number };
  getKeyboardHeight?: () => number;
  subscribeInsets?: (cb: (insets: SystemInsets) => void) => () => void;
  /** Sink for `layout.topBar.setTopBar` declarations from this module. */
  setTopBar?: (decl: TopBarDeclaration | null) => void;
  /** Registry hook for `layout.topBar.onTopAction` handlers (direct,
   *  in-shell modules); sandbox guests receive clicks over the channel. */
  registerTopActionHandler?: (cb: (actionId: string) => void) => () => void;
  platform: PlatformName;
  locale: string;
}): RideModuleSdk {
  let subPath = '/';
  const doModuleExtHttp = opts.moduleExtHttp ?? hostApi.moduleExtHttp;
  const doModuleRpc = opts.moduleRpc ?? hostApi.moduleRpc;
  const doStreamSubscribe = opts.moduleStreamSubscribe ?? hostApi.moduleStreamSubscribe;
  const doStreamUnsubscribe = opts.moduleStreamUnsubscribe ?? hostApi.moduleStreamUnsubscribe;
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
    stream: {
      subscribe: <T = unknown>(
        req: { bundle?: string; module?: string; channel: string; filter?: unknown },
        cb: (event: ModuleStreamEvent<T>) => void,
      ) => {
        assertCapability('module:streamSubscribe', req);
        const target = parseModuleTarget(req, caller);
        const targetBundle = target.bundle ?? opts.bundleId;
        const targetModule = target.module === 'self' ? opts.moduleId : target.module;
        let disposed = false;
        let streamId: string | null = null;
        void doStreamSubscribe<T>(
          opts.bundleId,
          opts.moduleId,
          targetBundle,
          targetModule,
          req.channel,
          (ev) => {
            if (!disposed) cb(ev);
          },
          req.filter,
        )
          .then((id) => {
            if (disposed) {
              void doStreamUnsubscribe(id).catch(() => {});
            } else {
              streamId = id;
            }
          })
          .catch(() => {});
        return () => {
          disposed = true;
          if (streamId) {
            const id = streamId;
            streamId = null;
            void doStreamUnsubscribe(id).catch(() => {});
          }
        };
      },
    },
    slots: {
      list: async (slotId) => {
        assertCapability('slots:list', { slotId });
        return opts.slots ? opts.slots.list(slotId) : [];
      },
      open: async (slotOpts) => {
        assertCapability('slots:open', slotOpts);
        await opts.slots?.open(slotOpts);
      },
      close: async (slotId) => {
        assertCapability('slots:close', { slotId });
        await opts.slots?.close(slotId);
      },
    },
    media: {
      uploadPath: async (scope, path, target) => {
        assertCapability('media:uploadPath', { scope, path, ...target });
        const doUpload = opts.media?.uploadPath ?? hostApi.uploadMediaPath;
        return doUpload(scope, path, target?.bundle, target?.module);
      },
      size: async (scope, path, target) => {
        const doSize = opts.media?.size ?? hostApi.mediaSize;
        return doSize(scope, path, target?.bundle, target?.module);
      },
      streamInfo: async () => {
        if (opts.media?.streamInfo) {
          return opts.media.streamInfo();
        }
        return isTauriEnvironment() ? hostApi.mediaStreamInfo() : activeMediaProxy;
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
      previewImage: async (src, alt) => {
        assertCapability('ui:previewImage', { src, alt });
        await opts.previewImage?.(src, alt);
      },
    },
    layout: {
      getSafeAreaInsets:
        opts.getSafeAreaInsets ?? (() => ({ top: 0, right: 0, bottom: 0, left: 0 })),
      getKeyboardHeight: opts.getKeyboardHeight ?? (() => 0),
      subscribeInsets: (cb) => {
        if (opts.subscribeInsets) {
          return opts.subscribeInsets(cb);
        }
        const edges = opts.getSafeAreaInsets?.() ?? { top: 0, right: 0, bottom: 0, left: 0 };
        cb({ ...edges, ime: opts.getKeyboardHeight?.() ?? 0 });
        return () => {};
      },
      getPlatform: () => opts.platform,
      getLocale: () => opts.locale,
      topBar: {
        setTopBar: (decl) => {
          assertCapability('layout:setTopBar', { decl });
          if (opts.scope !== undefined && opts.scope !== 'main') return;
          opts.setTopBar?.(decl);
        },
        onTopAction: (cb) => {
          assertCapability('layout:setTopBar', {});
          if (opts.scope !== undefined && opts.scope !== 'main') {
            return () => {};
          }
          if (opts.registerTopActionHandler) {
            return opts.registerTopActionHandler(cb);
          }
          // No host dispatch channel wired: actions cannot arrive, so
          // the registration is a no-op rather than a dead listener set.
          return () => {};
        },
      },
    },
  };
}
