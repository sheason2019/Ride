import { Channel, invoke } from '@tauri-apps/api/core';
import type {
  AgentView,
  BootStatus,
  BundleReport,
  BundleSyncState,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  LiveState,
  ModelView,
  PlatformName,
  PrefsSnapshot,
  PromptView,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
  SystemInsets,
} from './types';

export function isTauriEnvironment(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

const decoder = new TextDecoder();

export function decodeHostEventPayload(payload: ArrayBuffer | Uint8Array | string | HostEventFrame): HostEventFrame {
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
  windowAction: (action: 'minimize' | 'toggle_maximize' | 'close' | 'toggle_fullscreen' | 'is_fullscreen') =>
    invoke<boolean>('window_action', { action }),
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

  startAgent: (name: string, model: string | null, effort: string | null, text: string, mediaHandles: string[] = []) =>
    invoke<AgentView>('start_agent', { name, model, effort, text, mediaHandles }),
  createAgent: (name: string, model: string | null, effort: string | null) =>
    invoke<AgentView>('create_agent', { name, model, effort }),
  getAgent: (id: string) => invoke<AgentView>('get_agent', { id }),
  deleteAgent: (id: string) => invoke<string[]>('delete_agent', { id }),
  setModel: (model: string) => invoke<void>('set_model', { model }),
  setEffort: (effort: string | null) => invoke<void>('set_effort', { effort }),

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
  ) =>
    invoke<ExtHttpReply<Res>>('ext_http', { module, method, path, query, body }),

  uploadMediaBytes: (scope: string, bytes: Uint8Array) =>
    invoke<string>('upload_media_bytes', { scope, bytes: Array.from(bytes) }),
  mediaSize: (scope: string, path: string) =>
    invoke<[number, number] | null>('media_size', { scope, path }),
  mediaPath: (scope: string, path: string) =>
    invoke<string>('media_path', { scope, path }),
  mediaOk: (path: string) => invoke<boolean>('media_ok', { path }),
};

export function createHostModuleSdk(opts: {
  moduleId: string;
  getContext: () => Promise<RideModuleContext>;
  subscribeContext: (cb: (ctx: RideModuleContext) => void) => () => void;
  getThemeSnapshot: () => RideThemeSnapshot;
  onThemeChange: (cb: (snapshot: RideThemeSnapshot) => void) => () => void;
  navigateApp: (route: string) => Promise<void>;
  toast: (message: string, severity?: 'info' | 'success' | 'warning' | 'error') => void;
  platform: PlatformName;
  locale: string;
}): RideModuleSdk {
  let subPath = '/';
  return {
    ext: {
      http: (req) =>
        hostApi.extHttp(opts.moduleId, req.method, req.path, req.query ?? {}, req.body),
    },
    context: {
      get: opts.getContext,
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
      navigateApp: opts.navigateApp,
      goBack: async () => {
        if (typeof window !== 'undefined') window.history.back();
      },
    },
    ui: {
      toast: opts.toast,
      copyText: async (text) => {
        if (typeof navigator !== 'undefined' && navigator.clipboard) {
          await navigator.clipboard.writeText(text);
        }
      },
      openUrl: async (url) => {
        if (typeof window !== 'undefined') window.open(url, '_blank', 'noopener,noreferrer');
      },
      pickFiles: async () => [],
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getPlatform: () => opts.platform,
      getLocale: () => opts.locale,
    },
  };
}
