import { Channel, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { open } from '@tauri-apps/plugin-dialog';
import type { SystemInsets } from '@ride/sdk';
import {
  installAndroidApk,
  openAndroidEntryWindow,
  type OpenEntryWindowOptions,
} from './androidEntryBridge';
import type {
  AboutReport,
  AppUpdateCheckResult,
  AppUpdateInstallOutcome,
  AppUpdateProgressEvent,
  BatchInstallReport,
  BootStatus,
  ClusterResourceSnapshot,
  ModuleReport,
  ModuleSyncState,
  ModuleView,
  CandidateCatalogSnapshot,
  CandidateSourceView,
  CentralPrefsSnapshot,
  CentralStatusMap,
  HostEventFrame,
  PendingApprovalRequest,
  PermissionDecision,
  PermissionEnsureMode,
  PermissionEnsureResponse,
  RemoteModulePreview,
  RuntimeApprovalDecision,
  SharedStateMap,
  SyncedUiModule,
  UpdateChannel,
} from './hostTypes';

export type * from './hostTypes';

export function isTauriEnvironment(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

const PEER_CAPABILITY_HOST_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.localhost$/;

export function isAllowedRemoteUiUrl(
  raw: string | null | undefined,
  pageOrigin?: string,
  allowedCentralUrl?: string | null,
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
    const centralRaw = allowedCentralUrl?.trim();
    if (centralRaw) {
      let central: URL;
      try {
        central = new URL(centralRaw);
      } catch {
        return false;
      }
      if (central.protocol !== 'http:' && central.protocol !== 'https:') {
        return false;
      }
      const isPeerCapabilityOrigin =
        parsed.protocol === 'http:' && parsed.port !== '' && PEER_CAPABILITY_HOST_RE.test(host);
      const centralHost = central.hostname.toLowerCase();
      if (
        !isPeerCapabilityOrigin &&
        (parsed.protocol !== central.protocol ||
          parsed.port !== central.port ||
          host !== centralHost)
      ) {
        return false;
      }
    }
    return true;
  } catch {
    return false;
  }
}

export function resolveModuleEntryUrl(
  mod: SyncedUiModule,
  pageOrigin?: string,
  subPath?: string,
  allowedCentralUrl?: string | null,
): string {
  const baseUrl = mod.origin_url?.trim().replace(/\/+$/, '');
  if (!baseUrl || !isAllowedRemoteUiUrl(baseUrl, pageOrigin, allowedCentralUrl)) {
    return '';
  }
  const rawSub = subPath?.trim() ?? '';
  const qIdx = rawSub.indexOf('?');
  const rawPath = qIdx < 0 ? rawSub : rawSub.slice(0, qIdx);
  const rawQuery = qIdx < 0 ? '' : rawSub.slice(qIdx + 1);
  const cleanPath =
    !rawPath || rawPath === '/' ? '/' : rawPath.startsWith('/') ? rawPath : `/${rawPath}`;
  if (
    cleanPath.startsWith('//') ||
    cleanPath.includes('://') ||
    cleanPath.includes('\\') ||
    cleanPath.includes('#')
  ) {
    return '';
  }
  const baseWithPath = `${baseUrl}${cleanPath}`;
  const v = mod.ui_sha256?.trim();
  if (!rawQuery && !v) {
    return baseWithPath;
  }
  const params = new URLSearchParams(rawQuery);
  if (v) {
    params.set('v', v);
  }
  const qs = params.toString();
  return qs ? `${baseWithPath}?${qs}` : baseWithPath;
}

export const hostApi = {
  bootStatus: () => invoke<BootStatus>('boot_status'),
  bootRetry: () => invoke<BootStatus>('boot_retry'),
  stateLoad: () => invoke<SharedStateMap>('state_load'),
  statePatch: (patch: Record<string, unknown>) =>
    invoke<SharedStateMap>('state_patch', { patch }),
  centralsLoad: () => invoke<CentralPrefsSnapshot>('centrals_load'),
  windowAction: (
    action:
      | 'minimize'
      | 'toggle_maximize'
      | 'close'
      | 'toggle_fullscreen'
      | 'is_fullscreen'
      | 'is_maximized'
      | 'reveal_traffic_lights'
      | 'unmask_traffic_lights',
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

  centralSwitch: (url: string, secret?: string | null) =>
    invoke<BootStatus>('central_switch', { url, secret: secret ?? null }),
  centralForget: (url: string) => invoke<CentralPrefsSnapshot['centrals']>('central_forget', { url }),

  syncModules: () => invoke<ModuleSyncState>('sync_modules'),
  modulesList: () => invoke<ModuleView[]>('modules_list'),
  uiModulesList: () => invoke<SyncedUiModule[]>('ui_modules_list'),
  moduleWebTarget: (id: string) => invoke<SyncedUiModule | null>('module_web_target', { id }),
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
  moduleSetEnabled: (id: string, enabled: boolean, approve: string[] = []) =>
    invoke<ModuleReport>('module_set_enabled', { id, enabled, approve }),
  moduleRemove: (id: string, purge = false) =>
    invoke<unknown>('module_remove', { id, purge }),
  moduleVersion: () => invoke<{ peer: unknown; central: unknown }>('module_version'),
  aboutInfo: () => invoke<AboutReport>('about_info'),
  appUpdateCheck: (channel?: UpdateChannel | null) =>
    invoke<AppUpdateCheckResult>('app_update_check', { channel: channel ?? null }),
  appUpdateInstall: async (
    channel: UpdateChannel | null,
    onProgress: (event: AppUpdateProgressEvent) => void,
  ): Promise<AppUpdateInstallOutcome> => {
    const progressChannel = new Channel<AppUpdateProgressEvent>();
    progressChannel.onmessage = onProgress;
    const outcome = await invoke<AppUpdateInstallOutcome>('app_update_install', {
      channel: channel ?? null,
      onEvent: progressChannel,
    });
    if (outcome.status === 'apk_ready') {
      const handoff = installAndroidApk(outcome.apk_path);
      if (handoff === 'started') {
        return { status: 'android_installer_started' };
      }
      if (handoff === 'permission_required') {
        return { status: 'android_permission_required', apk_path: outcome.apk_path };
      }
      if (handoff && typeof handoff === 'object' && 'error' in handoff) {
        throw { code: 'update_android_install', message: handoff.error };
      }
      throw {
        code: 'update_android_install',
        message: 'Android installer bridge is unavailable',
      };
    }
    return outcome;
  },
  installAndroidApk,
  subscribeResourceStats: async (
    targetUrl: string | null,
    onSnapshot: (snapshot: ClusterResourceSnapshot) => void,
  ): Promise<number> => {
    const channel = new Channel<ClusterResourceSnapshot>();
    channel.onmessage = onSnapshot;
    return invoke<number>('subscribe_resource_stats', {
      targetUrl: targetUrl && targetUrl.trim() ? targetUrl.trim() : null,
      onEvent: channel,
    });
  },
  unsubscribeResourceStats: (streamId?: number) =>
    invoke<void>('unsubscribe_resource_stats', { streamId: streamId ?? null }),
  permissionsPending: () => invoke<PendingApprovalRequest[]>('permissions_pending'),
  permissionResolve: (requestId: string, decision: RuntimeApprovalDecision) =>
    invoke<boolean>('permission_resolve', { requestId, decision }),
  permissionSetGrant: (packageId: string, permission: string, decision: PermissionDecision) =>
    invoke<ModuleReport>('permission_set_grant', { packageId, permission, decision }),
  permissionEnsure: (
    packageId: string,
    permission: string,
    opts?: { mode?: PermissionEnsureMode; detail?: string; guide?: boolean },
  ) =>
    invoke<PermissionEnsureResponse>('permission_ensure', {
      packageId,
      permission,
      mode: opts?.mode ?? null,
      detail: opts?.detail ?? null,
      guide: opts?.guide ?? false,
    }),

  subscribeHostEvents: async <Frame = HostEventFrame>(onFrame: (frame: Frame) => void) => {
    const channel = new Channel<Frame>();
    channel.onmessage = onFrame;
    await invoke<void>('subscribe_host_events', { onEvent: channel });
  },

  subscribeCentralStatuses: async (onUpdate: (statuses: CentralStatusMap) => void) => {
    const channel = new Channel<CentralStatusMap>();
    channel.onmessage = onUpdate;
    await invoke<void>('subscribe_central_statuses', { onEvent: channel });
  },

  openEntryWindow: async (opts: OpenEntryWindowOptions): Promise<boolean> =>
    openAndroidEntryWindow(opts),

  async pickModuleArchive(): Promise<{ path?: string; bytes?: Uint8Array } | null> {
    const selected = await open({
      multiple: false,
      filters: [{ name: 'Ride OCI Module', extensions: ['tar', 'gz'] }],
    });
    if (!selected || Array.isArray(selected)) return null;
    return { path: selected };
  },
};
