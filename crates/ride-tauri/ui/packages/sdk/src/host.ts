import { Channel, invoke } from '@tauri-apps/api/core';
import { isCapabilityAllowed, requiredCapability } from './sandbox';
import type {
  AgentView,
  BootStatus,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  LiveState,
  MediaProxyInfo,
  ModelView,
  PickedFileMeta,
  PlatformName,
  PrefsSnapshot,
  PromptView,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SyncedUiModule,
  SystemInsets,
} from './types';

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

const decoder = new TextDecoder();

export function decodeHostEventPayload(
  payload: ArrayBuffer | Uint8Array | string | HostEventFrame,
): HostEventFrame {
  if (typeof payload === 'string') {
    return JSON.parse(payload) as HostEventFrame;
  }
  if (payload instanceof ArrayBuffer) {
    return JSON.parse(decoder.decode(new Uint8Array(payload))) as HostEventFrame;
  }
  if (payload instanceof Uint8Array) {
    return JSON.parse(decoder.decode(payload)) as HostEventFrame;
  }
  return payload;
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

  subscribeHostEvents: async (onFrame: (frame: HostEventFrame) => void) => {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (raw) => {
      onFrame(decodeHostEventPayload(raw));
    };
    await invoke<void>('subscribe_host_events', { onEvent: channel });
  },
  select: (agentId: string) => invoke<void>('select', { agentId }),
  unselect: () => invoke<void>('unselect'),
  selected: () => invoke<string | null>('selected'),
  openSubAgent: (agentId: string) => invoke<AgentView>('open_sub_agent', { agentId }),
  rowCount: () => invoke<number>('row_count'),
  promptAt: (agentId: string, index: number) =>
    invoke<PromptView | null>('prompt_at', { agentId, index }),
  watchRow: async (agentId: string, index: number, onTick: () => void) => {
    const channel = new Channel<null>();
    channel.onmessage = () => onTick();
    await invoke<void>('watch_row', { agentId, index, onTick: channel });
  },
  liveState: () => invoke<LiveState>('live_state'),
  sendChat: (agentId: string, text: string, mediaHandles: string[] = []) =>
    invoke<void>('send_chat', { agentId, text, mediaHandles }),
  interrupt: () => invoke<void>('interrupt'),
  compact: () => invoke<void>('compact'),
  withdraw: () => invoke<unknown>('withdraw'),
  runSlash: (agentId: string, line: string) => invoke<void>('run_slash', { agentId, line }),
  resolveSlash: (line: string, selected: number) =>
    invoke<string | null>('resolve_slash', { line, selected }),

  startAgent: (
    name: string,
    model: string | null,
    effort: string | null,
    text: string,
    mediaHandles: string[] = [],
  ) => invoke<AgentView>('start_agent', { name, model, effort, text, mediaHandles }),
  createAgent: (name: string, model: string | null, effort: string | null) =>
    invoke<AgentView>('create_agent', { name, model, effort }),
  getAgent: (id: string) => invoke<AgentView>('get_agent', { id }),
  deleteAgent: (id: string) => invoke<string[]>('delete_agent', { id }),
  setModel: (model: string) => invoke<void>('set_model', { model }),
  setEffort: (effort: string | null) => invoke<void>('set_effort', { effort }),
  exportAgent: (id: string, path: string) => invoke<void>('export_agent', { id, path }),
  importBundle: (path: string) => invoke<unknown>('import_bundle', { path }),

  meta: () => invoke<{ efforts: string[]; api_types: string[]; default_api_type: string }>('meta'),
  getConfig: () => invoke<unknown>('get_config'),
  saveConfig: (patch: unknown) => invoke<ModelView[]>('save_config', { patch }),
  reloadConfig: () => invoke<{ models: ModelView[]; summary: string }>('reload_config'),
  configIssues: (raw: string) => invoke<string[]>('config_issues', { raw }),
  exportSettings: () => invoke<string>('export_settings'),
  importSettings: (raw: string) => invoke<ModelView[]>('import_settings', { raw }),

  extHttp: <Res = unknown>(
    module: string,
    method: string,
    path: string,
    query: Record<string, string> = {},
    body?: unknown,
  ) => invoke<ExtHttpReply<Res>>('ext_http', { module, method, path, query, body }),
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

export interface RideSharedRuntime {
  React: unknown;
  ReactDOM: unknown;
  jsxRuntime: unknown;
  ui: unknown;
  tokens: unknown;
}

export function registerSharedRuntime(shared: RideSharedRuntime): void {
  (globalThis as Record<string, unknown>).__RIDE_SHARED__ = shared;
}

export function getSharedRuntime(): RideSharedRuntime | undefined {
  return (globalThis as Record<string, unknown>).__RIDE_SHARED__ as RideSharedRuntime | undefined;
}

export function createHostModuleSdk(opts: {
  moduleId: string;
  bundleId?: string;
  capabilities?: string[];
  legacyEngineActive?: boolean;
  extHttp?: <Res = unknown>(
    module: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ) => Promise<ExtHttpReply<Res>>;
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
  getContext: () => Promise<RideModuleContext>;
  subscribeContext: (cb: (ctx: RideModuleContext) => void) => () => void;
  getThemeSnapshot: () => RideThemeSnapshot;
  onThemeChange: (cb: (snapshot: RideThemeSnapshot) => void) => () => void;
  navigateApp: (route: string) => Promise<void>;
  goBack?: () => Promise<void>;
  toast: (message: string, severity?: 'info' | 'success' | 'warning' | 'error') => void;
  openUrl?: (url: string) => Promise<void>;
  pickFiles?: (opts?: { multiple?: boolean; accept?: string[] }) => Promise<PickedFileMeta[]>;
  getSafeAreaInsets?: () => { top: number; right: number; bottom: number; left: number };
  platform: PlatformName;
  locale: string;
}): RideModuleSdk {
  let subPath = '/';
  const doExtHttp = opts.extHttp ?? hostApi.extHttp;
  const doModuleExtHttp = opts.moduleExtHttp ?? hostApi.moduleExtHttp;
  const allowed = opts.capabilities ? new Set(opts.capabilities) : null;
  const caller = { bundle: opts.bundleId, module: opts.moduleId };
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
        const rawMod = req.module?.trim() ?? '';
        const slashIdx = rawMod.indexOf('/');
        const parsedBundle = slashIdx > 0 ? rawMod.slice(0, slashIdx) : '';
        const parsedModule = slashIdx > 0 ? rawMod.slice(slashIdx + 1) : rawMod;
        const targetModule =
          !parsedModule || parsedModule === 'self' ? opts.moduleId : parsedModule;
        const targetBundle = req.bundle?.trim() || parsedBundle || opts.bundleId;
        if (
          (opts.moduleExtHttp || !opts.extHttp) &&
          opts.bundleId &&
          targetBundle &&
          (req.bundle || parsedBundle || !opts.legacyEngineActive)
        ) {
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
        }
        return doExtHttp(targetModule, req.method, req.path, req.query ?? {}, req.body);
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
