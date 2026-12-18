import { Channel, invoke } from '@tauri-apps/api/core';
import { createSubPathController } from './navigation';
import {
  isCapabilityAllowed,
  parseModuleTarget,
  requiredCapability,
  type TopicBroker,
} from './sandbox';
import type { ThemePreference } from '@ride/tokens';
import type {
  BootStatus,
  BundleCatalogConfig,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  LocalePreference,
  MediaProxyInfo,
  ModuleStreamEvent,
  NavigationStateSnapshot,
  PickedFileMeta,
  PlatformName,
  PreferencesSnapshot,
  PrefsSnapshot,
  RemoteBundlePreview,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SlotEntry,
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
  storageKey: string,
  entryRelPath: string,
  platform: PlatformName = detectPlatform(),
  versionTag?: string | null,
  pageOrigin?: string,
): string {
  const cleanRel = entryRelPath.replace(/^\/+/, '');
  const k = encodeURIComponent(storageKey);
  const base = `${customSchemeBase('ride-mod', platform, pageOrigin)}${k}/${cleanRel}`;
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
      mod.storage_key,
      L2_ESM_WRAPPER_HTML,
      platform,
      versionTag,
      pageOrigin,
    );
    const entryUrl = modAssetUrl(mod.storage_key, rel, platform, versionTag, pageOrigin);
    return {
      iframeSrc,
      entryRelPath: rel,
      entryUrl,
    };
  }
  return {
    iframeSrc: modAssetUrl(mod.storage_key, rel, platform, versionTag, pageOrigin),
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
  bootRetry: () => invoke<BootStatus>('boot_retry'),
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
  bundleInstallBytes: (bytes: Uint8Array, approve: string[] = []) =>
    invoke<BundleReport>('bundle_install_bytes', { bytes: Array.from(bytes), approve }),
  bundleInstallPath: (path: string, approve: string[] = []) =>
    invoke<BundleReport>('bundle_install_path', { path, approve }),
  bundleInspectRemote: (spec: string) =>
    invoke<RemoteBundlePreview>('bundle_inspect_remote', { spec }),
  bundleInstallUrl: (spec: string, approve: string[] = []) =>
    invoke<BundleReport>('bundle_install_url', { spec, approve }),
  bundleUpgrade: (id: string, approve: string[] = []) =>
    invoke<BundleReport>('bundle_upgrade', { id, approve }),
  bundleRollback: (id: string) =>
    invoke<BundleReport>('bundle_rollback', { id }),
  bundleGc: () => invoke<import('./types').GcReport>('bundle_gc'),
  bundleSetEnabled: (id: string, enabled: boolean, approve: string[] = []) =>
    invoke<BundleReport>('bundle_set_enabled', { id, enabled, approve }),
  bundleRemove: (id: string, purge = false) =>
    invoke<unknown>('bundle_remove', { id, purge }),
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
    caller: string,
    target: string,
    method: string,
    path: string,
    query: Record<string, string> = {},
    body?: unknown,
  ) =>
    invoke<ExtHttpReply<Res>>('module_ext_http', {
      caller,
      target,
      method,
      path,
      query,
      body,
    }),
  moduleRpc: <Res = unknown>(
    caller: string,
    target: string,
    request: unknown,
    channel?: string | null,
  ) =>
    invoke<Res>('module_rpc', {
      caller,
      target,
      channel: channel ?? null,
      request,
    }),
  moduleStreamSubscribe: async <T = unknown>(
    caller: string,
    target: string,
    channelName: string,
    onEvent: (event: ModuleStreamEvent<T>) => void,
    filter?: unknown,
  ): Promise<string> => {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (raw) => {
      onEvent(decodeHostEventPayload<ModuleStreamEvent<T>>(raw));
    };
    return invoke<string>('module_stream_subscribe', {
      caller,
      target,
      channel: channelName,
      filter: filter ?? null,
      onEvent: channel,
    });
  },
  moduleStreamUnsubscribe: (streamId: string) =>
    invoke<boolean>('module_stream_unsubscribe', { streamId }),

  moduleStorageGet: (id: string, key: string) =>
    invoke<string | null>('module_storage_get', { id, key }),
  moduleStorageSet: (id: string, key: string, value: string) =>
    invoke<void>('module_storage_set', { id, key, value }),
  moduleStorageRemove: (id: string, key: string) =>
    invoke<void>('module_storage_remove', { id, key }),
  moduleStorageKeys: (id: string) =>
    invoke<string[]>('module_storage_keys', { id }),

  uploadMediaBytes: (scope: string, bytes: Uint8Array, target?: string) =>
    invoke<string>('upload_media_bytes', {
      scope,
      bytes: Array.from(bytes),
      target: target ?? null,
    }),
  uploadMediaPath: (scope: string, path: string, target?: string) =>
    invoke<string>('upload_media_path', {
      scope,
      path,
      target: target ?? null,
    }),
  mediaStreamInfo: () => invoke<MediaProxyInfo | null>('media_stream_info'),
  mediaSize: (scope: string, path: string, target?: string) =>
    invoke<[number, number] | null>('media_size', {
      scope,
      path,
      target: target ?? null,
    }),
  mediaPath: (scope: string, path: string, target?: string) =>
    invoke<string>('media_path', {
      scope,
      path,
      target: target ?? null,
    }),
  mediaOk: (path: string, target?: string) =>
    invoke<boolean>('media_ok', {
      path,
      target: target ?? null,
    }),
};

export interface HostStorageAdapter {
  get: (id: string, key: string) => Promise<string | null>;
  set: (id: string, key: string, value: string) => Promise<void>;
  remove: (id: string, key: string) => Promise<void>;
  keys: (id: string) => Promise<string[]>;
}

export interface HostSlotAdapter {
  list: (slotId: string) => Promise<SlotEntry[]>;
  open: (opts: {
    slotId: string;
    target?: string;
    route?: string;
    params?: Record<string, unknown>;
    title?: string;
  }) => Promise<void>;
  close: (slotId?: string) => Promise<void>;
}

export function createHostModuleSdk(opts: {
  moduleId: string;
  /** Host mount scope; absent/`main` owns main-route sub-path sync. */
  scope?: string;
  capabilities?: string[];
  sharedContextTopics?: string[];
  moduleExtHttp?: <Res = unknown>(
    caller: string,
    target: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ) => Promise<ExtHttpReply<Res>>;
  moduleRpc?: <Res = unknown>(
    caller: string,
    target: string,
    request: unknown,
    channel?: string | null,
  ) => Promise<Res>;
  moduleStreamSubscribe?: <T = unknown>(
    caller: string,
    target: string,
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
      target?: string,
    ) => Promise<string>;
    size?: (
      scope: string,
      path: string,
      target?: string,
    ) => Promise<[number, number] | null>;
    streamInfo?: () => Promise<MediaProxyInfo | null>;
  };
  topicBroker?: TopicBroker;
  getContext: () => Promise<RideModuleContext>;
  subscribeContext: (cb: (ctx: RideModuleContext) => void) => () => void;
  getThemeSnapshot: () => RideThemeSnapshot;
  onThemeChange: (cb: (snapshot: RideThemeSnapshot) => void) => () => void;
  initialSubPath?: string;
  onPushSubPath?: (subPath: string, opts?: { replace?: boolean }) => void;
  navigateApp: (route: string) => Promise<void>;
  navigateModule?: (
    target: string,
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
  getNavigationState?: () => NavigationStateSnapshot;
  subscribeNavigationState?: (cb: (state: NavigationStateSnapshot) => void) => () => void;
  openCommandPalette?: () => void | Promise<void>;
  getPreferences?: () => PreferencesSnapshot;
  subscribePreferences?: (cb: (prefs: PreferencesSnapshot) => void) => () => void;
  setThemePreference?: (theme: ThemePreference) => void | Promise<void>;
  setLocalePreference?: (locale: LocalePreference) => void | Promise<void>;
  platform: PlatformName;
  locale: string;
}): RideModuleSdk {
  const subPaths = createSubPathController({
    initialSubPath: opts.initialSubPath,
    onEmit: (next, pushOpts) => {
      if (opts.scope === undefined || opts.scope === 'main') {
        opts.onPushSubPath?.(next, pushOpts);
      }
    },
  });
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
    id: opts.moduleId,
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
        const targetId = target.target === 'self' ? opts.moduleId : target.target;
        return doModuleExtHttp(
          opts.moduleId,
          targetId,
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
        const targetId = target.target === 'self' ? opts.moduleId : target.target;
        return doModuleRpc(
          opts.moduleId,
          targetId,
          req.request,
          req.channel ?? null,
        );
      },
    },
    stream: {
      subscribe: <T = unknown>(
        req: { target?: string; channel: string; filter?: unknown },
        cb: (event: ModuleStreamEvent<T>) => void,
      ) => {
        assertCapability('module:streamSubscribe', req);
        const target = parseModuleTarget(req, caller);
        const targetId = target.target === 'self' ? opts.moduleId : target.target;
        let disposed = false;
        let streamId: string | null = null;
        void doStreamSubscribe<T>(
          opts.moduleId,
          targetId,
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
        assertCapability('media:uploadPath', { scope, path, target });
        const doUpload = opts.media?.uploadPath ?? hostApi.uploadMediaPath;
        return doUpload(scope, path, target);
      },
      size: async (scope, path, target) => {
        const doSize = opts.media?.size ?? hostApi.mediaSize;
        return doSize(scope, path, target);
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
        const raw = await storageAdapter.get(opts.moduleId, key);
        return decodeStorageValue<T>(raw);
      },
      set: async (key, value) => {
        assertCapability('storage:set', { key });
        await storageAdapter.set(
          opts.moduleId,
          key,
          encodeStorageValue(value),
        );
      },
      remove: async (key) => {
        assertCapability('storage:remove', { key });
        await storageAdapter.remove(opts.moduleId, key);
      },
      keys: async () => {
        assertCapability('storage:keys', {});
        return storageAdapter.keys(opts.moduleId);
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
      getSubPath: subPaths.getSubPath,
      pushSubPath: subPaths.pushSubPath,
      subscribeSubPath: subPaths.subscribeSubPath,
      navigateApp: async (route) => {
        assertCapability('navigation:navigateApp', { targetRoute: route });
        return opts.navigateApp(route);
      },
      navigateModule: async (target, path = '/', params = {}) => {
        assertCapability('navigation:navigateModule', { target, path, params });
        if (opts.navigateModule) {
          return opts.navigateModule(target, path, params);
        }
        const clean = path.startsWith('/') ? path : `/${path}`;
        const encoded = `/m/${encodeURIComponent(target)}${clean === '/' ? '' : clean}`;
        return opts.navigateApp(encoded);
      },
      goBack: async () => {
        assertCapability('navigation:goBack');
        if (opts.goBack) {
          return opts.goBack();
        }
        if (typeof window !== 'undefined') window.history.back();
      },
      getState: async () => {
        assertCapability('navigation:getState');
        return (
          opts.getNavigationState?.() ?? {
            routes: [],
            activeAppPath: '/',
            activeNavKey: null,
            daemonLabel: '',
            daemonReady: true,
            connectionReady: true,
            pendingBundleCount: 0,
          }
        );
      },
      subscribeState: (cb) => {
        assertCapability('navigation:getState');
        const initial =
          opts.getNavigationState?.() ?? {
            routes: [],
            activeAppPath: '/',
            activeNavKey: null,
            daemonLabel: '',
            daemonReady: true,
            connectionReady: true,
            pendingBundleCount: 0,
          };
        cb(initial);
        return opts.subscribeNavigationState ? opts.subscribeNavigationState(cb) : () => {};
      },
      openCommandPalette: async () => {
        assertCapability('navigation:openCommandPalette');
        await opts.openCommandPalette?.();
      },
    },
    preferences: {
      get: async () => {
        assertCapability('preferences:get');
        return opts.getPreferences?.() ?? { theme: 'system', locale: 'system' };
      },
      setTheme: async (theme) => {
        assertCapability('preferences:setTheme', { theme });
        await opts.setThemePreference?.(theme);
      },
      setLocale: async (locale) => {
        assertCapability('preferences:setLocale', { locale });
        await opts.setLocalePreference?.(locale);
      },
      subscribe: (cb) => {
        assertCapability('preferences:get');
        cb(opts.getPreferences?.() ?? { theme: 'system', locale: 'system' });
        return opts.subscribePreferences ? opts.subscribePreferences(cb) : () => {};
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
    },
  };
}
