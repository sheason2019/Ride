import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import {
  customSchemeUrlBase,
  detectPlatform,
  type ModuleStreamEvent,
  type PlatformName,
  type SharedStateMap,
  type SystemInsets,
} from '@ride/sdk';
import type {
  BootStatus,
  BundleCatalogConfig,
  BundleReport,
  BundleSyncState,
  BundleView,
  DaemonPrefsSnapshot,
  GcReport,
  HostEventFrame,
  RemoteBundlePreview,
  SyncedUiModule,
} from './hostTypes';

export type * from './hostTypes';

export function isTauriEnvironment(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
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
  const base = `${customSchemeUrlBase('ride-mod', platform, pageOrigin)}${k}/${cleanRel}`;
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

export function isAllowedRemoteUiUrl(
  raw: string | null | undefined,
  pageOrigin?: string,
): boolean {
  if (typeof raw !== 'string') return false;
  const trimmed = raw.trim();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
      return false;
    }
    const host = parsed.hostname.toLowerCase();
    if (
      host === 'tauri.localhost' ||
      host === 'ride-mod.localhost' ||
      host === 'asset.localhost' ||
      host === 'ipc.localhost' ||
      host.endsWith('.tauri.localhost')
    ) {
      return false;
    }
    const currentOrigin =
      pageOrigin ?? (typeof window !== 'undefined' ? (window.location?.origin ?? '') : '');
    if (currentOrigin && currentOrigin !== 'null' && parsed.origin === currentOrigin) {
      return false;
    }
    return true;
  } catch {
    return false;
  }
}

export function resolveL2ModuleEntry(
  mod: SyncedUiModule,
  platform: PlatformName = detectPlatform(),
  pageOrigin?: string,
): { iframeSrc: string } {
  if (isAllowedRemoteUiUrl(mod.ui.remote_url, pageOrigin)) {
    return { iframeSrc: mod.ui.remote_url!.trim() };
  }
  const rel = entryRelToAssets(mod.ui.assets, mod.ui.entry) || 'index.html';
  const versionTag = mod.ui_sha256?.trim() || undefined;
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

export const hostApi = {
  bootStatus: () => invoke<BootStatus>('boot_status'),
  bootRetry: () => invoke<BootStatus>('boot_retry'),
  stateLoad: () => invoke<SharedStateMap>('state_load'),
  statePatch: (patch: Record<string, unknown>, caller?: string | null) =>
    invoke<SharedStateMap>('state_patch', { patch, caller: caller ?? null }),
  daemonsLoad: () => invoke<DaemonPrefsSnapshot>('daemons_load'),
  windowAction: (
    action: 'minimize' | 'toggle_maximize' | 'close' | 'toggle_fullscreen' | 'is_fullscreen',
  ) => invoke<boolean>('window_action', { action }),
  windowSetTheme: (theme: 'system' | 'light' | 'dark') =>
    invoke<void>('window_set_theme', { theme }),
  subscribeWindowState: (onState: (state: { fullscreen: boolean; maximized: boolean }) => void) =>
    listen<{ fullscreen: boolean; maximized: boolean }>('ride://window-state', (ev) => {
      if (ev.payload) {
        onState({
          fullscreen: Boolean(ev.payload.fullscreen),
          maximized: Boolean(ev.payload.maximized),
        });
      }
    }),
  getSystemInsets: () => invoke<SystemInsets>('get_system_insets'),

  daemonList: () => invoke<DaemonPrefsSnapshot['daemons']>('daemon_list'),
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
    invoke<DaemonPrefsSnapshot['daemons']>('daemon_remember', { url, token: token ?? null }),
  daemonForget: (url: string) => invoke<DaemonPrefsSnapshot['daemons']>('daemon_forget', { url }),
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
  bundleGc: () => invoke<GcReport>('bundle_gc'),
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

  mediaResolveUrl: async (scope: string, path: string): Promise<string> => {
    const filePath = await invoke<string>('media_resolve_path', { scope, path });
    return convertFileSrc(filePath);
  },
};
