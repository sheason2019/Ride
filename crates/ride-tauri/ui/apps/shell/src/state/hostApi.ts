import { Channel, convertFileSrc, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import {
  type ModuleStreamEvent,
  type SharedStateMap,
  type SystemInsets,
} from '@ride/sdk';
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
  RemoteModulePreview,
  SyncedUiModule,
} from './hostTypes';

export type * from './hostTypes';

export function isTauriEnvironment(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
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
  pageOrigin?: string,
): { iframeSrc: string } {
  if (isAllowedRemoteUiUrl(mod.ui.remote_url, pageOrigin)) {
    return { iframeSrc: mod.ui.remote_url!.trim() };
  }
  const baseUrl = mod.assets_base_url?.trim().replace(/\/+$/, '');
  if (!baseUrl || !isAllowedRemoteUiUrl(baseUrl, pageOrigin)) {
    return { iframeSrc: '' };
  }
  const rel = (entryRelToAssets(mod.ui.assets, mod.ui.entry) || 'index.html').replace(/^\/+/, '');
  const url = `${baseUrl}/${rel}`;
  const v = mod.ui_sha256?.trim();
  return {
    iframeSrc: v ? `${url}?v=${encodeURIComponent(v)}` : url,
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

  daemonSwitch: (url: string, secret?: string | null) =>
    invoke<BootStatus>('daemon_switch', { url, secret: secret ?? null }),
  daemonReconnect: () => invoke<void>('daemon_reconnect'),
  daemonForget: (url: string) => invoke<DaemonPrefsSnapshot['daemons']>('daemon_forget', { url }),

  syncModules: () => invoke<ModuleSyncState>('sync_modules'),
  modulesList: () => invoke<ModuleView[]>('modules_list'),
  uiModulesList: () => invoke<SyncedUiModule[]>('ui_modules_list'),
  moduleInstallBytes: (bytes: Uint8Array, approve: string[] = []) =>
    invoke<ModuleReport>('module_install_bytes', { bytes: Array.from(bytes), approve }),
  moduleInstallPath: (path: string, approve: string[] = []) =>
    invoke<ModuleReport>('module_install_path', { path, approve }),
  moduleInspectRemote: (spec: string) =>
    invoke<RemoteModulePreview>('module_inspect_remote', { spec }),
  moduleInstallUrl: (spec: string, approve: string[] = []) =>
    invoke<ModuleReport>('module_install_url', { spec, approve }),
  moduleInstallBatch: (specs: string[]) =>
    invoke<BatchInstallReport>('module_install_batch', { specs }),
  candidateList: () => invoke<CandidateCatalogSnapshot>('candidate_list'),
  candidateSubscribe: (reference: string) =>
    invoke<CandidateSourceView>('candidate_subscribe', { reference }),
  candidateUnsubscribe: (reference: string) =>
    invoke<{ removed?: string }>('candidate_unsubscribe', { reference }),
  candidateSetEnabled: (reference: string, enabled: boolean) =>
    invoke<CandidateSourceView>('candidate_set_enabled', { reference, enabled }),
  candidateRefresh: (reference?: string | null) =>
    invoke<CandidateCatalogSnapshot>('candidate_refresh', { reference: reference ?? null }),
  candidateUpgrade: (refresh = true) =>
    invoke<BatchInstallReport>('candidate_upgrade', { refresh }),
  moduleRollback: (id: string) =>
    invoke<ModuleReport>('module_rollback', { id }),
  moduleSetEnabled: (id: string, enabled: boolean, approve: string[] = []) =>
    invoke<ModuleReport>('module_set_enabled', { id, enabled, approve }),
  moduleRemove: (id: string, purge = false) =>
    invoke<unknown>('module_remove', { id, purge }),
  moduleVersion: () => invoke<{ client: unknown; daemon: unknown }>('module_version'),

  subscribeHostEvents: async <Frame = HostEventFrame>(onFrame: (frame: Frame) => void) => {
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (raw) => {
      onFrame(decodeHostEventPayload<Frame>(raw));
    };
    await invoke<void>('subscribe_host_events', { onEvent: channel });
  },

  async pickModuleArchive(): Promise<{ path?: string; bytes?: Uint8Array } | null> {
    const selected = await open({
      multiple: false,
      filters: [{ name: 'Ride OCI Module', extensions: ['tar', 'gz'] }],
    });
    if (!selected || Array.isArray(selected)) return null;
    return { path: selected };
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
