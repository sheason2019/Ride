import type { HostBridge } from './hostBridge';
import type {
  BootStatus,
  CentralPrefsSnapshot,
  HostEventFrame,
  HostFailure,
  ModuleReport,
  ModuleSyncState,
  ModuleView,
  PendingApprovalRequest,
  PermissionDecision,
  PermissionEnsureMode,
  PermissionEnsureResponse,
  RuntimeApprovalDecision,
  SharedStateMap,
  SyncedUiModule,
} from './hostTypes';

export interface DedicatedEntryContext {
  slotIndex: number;
  centralKey: string;
  moduleId: string;
  initialSubPath: string;
  title: string;
}

export interface OpenEntryWindowOptions {
  centralKey: string;
  moduleId: string;
  subPath?: string;
  title?: string;
}

interface RideAndroidMainGlobal {
  openEntryWindow?: (
    centralKey: string,
    moduleId: string,
    subPath: string,
    title: string,
  ) => boolean;
  consumeInitialHashRoute?: () => string;
  installApk?: (apkPath: string) => string;
}

interface RideAndroidEntryHostGlobal {
  entryContextJson?: () => string;
  invoke?: (reqId: number, method: string, argsJson: string) => void;
  subscribeHostEvents?: () => void;
  updateTaskTitle?: (title: string) => void;
  openEntryWindow?: (
    centralKey: string,
    moduleId: string,
    subPath: string,
    title: string,
  ) => boolean;
  focusMainActivity?: (hashRoute: string) => void;
  moveToBack?: () => void;
  closeEntryTask?: () => void;
}

type EntryWindowGlobals = Window & {
  RideAndroidMain?: RideAndroidMainGlobal;
  RideAndroidEntryHost?: RideAndroidEntryHostGlobal;
  __rideOnEntryRpcResult?: (reqId: number, ok: boolean, payloadJson: string) => void;
  __rideOnEntryHostEvent?: (frameJson: string) => void;
  __rideOnEntryNavigate?: (moduleId: string, subPath: string) => void;
};

function getGlobals(): EntryWindowGlobals | null {
  if (typeof window === 'undefined') return null;
  return window as EntryWindowGlobals;
}

export function getDedicatedEntryContext(): DedicatedEntryContext | null {
  const host = getGlobals()?.RideAndroidEntryHost;
  if (!host?.entryContextJson) return null;
  try {
    const raw = host.entryContextJson();
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<DedicatedEntryContext>;
    if (typeof parsed.moduleId !== 'string' || !parsed.moduleId.trim()) return null;
    return {
      slotIndex: typeof parsed.slotIndex === 'number' ? parsed.slotIndex : 0,
      centralKey: typeof parsed.centralKey === 'string' ? parsed.centralKey.trim() : '',
      moduleId: parsed.moduleId.trim(),
      initialSubPath:
        typeof parsed.initialSubPath === 'string' && parsed.initialSubPath.trim()
          ? parsed.initialSubPath.trim()
          : '/',
      title:
        typeof parsed.title === 'string' && parsed.title.trim()
          ? parsed.title.trim()
          : parsed.moduleId.trim(),
    };
  } catch {
    return null;
  }
}

export function isAndroidEntryEnvironment(): boolean {
  return getDedicatedEntryContext() !== null;
}

export function openAndroidEntryWindow(opts: OpenEntryWindowOptions): boolean {
  const g = getGlobals();
  if (!g) return false;
  const subPath = opts.subPath?.trim() || '/';
  const title = opts.title?.trim() || opts.moduleId;
  if (g.RideAndroidMain?.openEntryWindow) {
    return Boolean(
      g.RideAndroidMain.openEntryWindow(opts.centralKey, opts.moduleId, subPath, title),
    );
  }
  if (g.RideAndroidEntryHost?.openEntryWindow) {
    return Boolean(
      g.RideAndroidEntryHost.openEntryWindow(opts.centralKey, opts.moduleId, subPath, title),
    );
  }
  return false;
}

export function consumeAndroidInitialHashRoute(): string | null {
  const raw = getGlobals()?.RideAndroidMain?.consumeInitialHashRoute?.();
  if (!raw) return null;
  const cleaned = raw.trim().replace(/^#/, '');
  return cleaned || null;
}

export function installAndroidApk(
  apkPath: string,
): 'started' | 'permission_required' | { error: string } | null {
  const fn = getGlobals()?.RideAndroidMain?.installApk;
  if (!fn) return null;
  const raw = fn(apkPath)?.trim() ?? '';
  if (raw === 'started') return 'started';
  if (raw === 'permission_required') return 'permission_required';
  if (raw.startsWith('error:')) {
    return { error: raw.slice('error:'.length).trim() || 'failed to launch Android installer' };
  }
  return { error: raw || 'unexpected response from Android installer' };
}

export function focusAndroidMainActivity(hashRoute: string): boolean {
  const host = getGlobals()?.RideAndroidEntryHost;
  if (!host?.focusMainActivity) return false;
  host.focusMainActivity(hashRoute);
  return true;
}

export function moveAndroidEntryToBack(): boolean {
  const host = getGlobals()?.RideAndroidEntryHost;
  if (!host?.moveToBack) return false;
  host.moveToBack();
  return true;
}

export function closeAndroidEntryTask(): boolean {
  const host = getGlobals()?.RideAndroidEntryHost;
  if (!host?.closeEntryTask) return false;
  host.closeEntryTask();
  return true;
}

export function syncAndroidEntryTaskTitle(title: string): void {
  const clean = title.trim();
  if (!clean) return;
  getGlobals()?.RideAndroidEntryHost?.updateTaskTitle?.(clean);
}

const bridgeCache = new WeakMap<RideAndroidEntryHostGlobal, HostBridge>();

export function createAndroidEntryHostBridge(): HostBridge {
  const existingHost = getGlobals()?.RideAndroidEntryHost;
  if (existingHost) {
    const cached = bridgeCache.get(existingHost);
    if (cached) return cached;
  }

  let nextReqId = 1;
  const pending = new Map<
    number,
    { resolve: (value: unknown) => void; reject: (err: unknown) => void }
  >();
  let eventListener: ((frame: HostEventFrame) => void) | null = null;

  const ensureGlobals = () => {
    const g = getGlobals();
    if (!g) return null;
    g.__rideOnEntryRpcResult = (reqId: number, ok: boolean, payloadJson: string) => {
      const waiter = pending.get(reqId);
      if (!waiter) return;
      pending.delete(reqId);
      try {
        const parsed = payloadJson ? (JSON.parse(payloadJson) as unknown) : null;
        if (ok) {
          waiter.resolve(parsed);
        } else {
          waiter.reject(
            (parsed && typeof parsed === 'object' ? parsed : {
              code: 'internal',
              message: String(parsed ?? payloadJson),
            }) as HostFailure,
          );
        }
      } catch (err) {
        waiter.reject({
          code: 'internal',
          message: err instanceof Error ? err.message : String(err),
        } satisfies HostFailure);
      }
    };
    g.__rideOnEntryHostEvent = (frameJson: string) => {
      if (!eventListener) return;
      try {
        const frame = JSON.parse(frameJson) as HostEventFrame;
        eventListener(frame);
      } catch (err) {
        console.warn('[androidEntryBridge] failed to parse host event:', err);
      }
    };
    return g;
  };

  const invokeEntry = <T>(method: string, args: Record<string, unknown> = {}): Promise<T> => {
    const g = ensureGlobals();
    const host = g?.RideAndroidEntryHost;
    if (!host?.invoke) {
      return Promise.reject({
        code: 'unavailable',
        message: 'Android entry host bridge is unavailable',
      } satisfies HostFailure);
    }
    const reqId = nextReqId++;
    return new Promise<T>((resolve, reject) => {
      pending.set(reqId, {
        resolve: (v) => resolve(v as T),
        reject,
      });
      host.invoke?.(reqId, method, JSON.stringify(args));
    });
  };

  ensureGlobals();

  const unsupported = (method: string): Promise<never> =>
    Promise.reject({
      code: 'forbidden',
      message: `${method} is only available in the main Ride window`,
    } satisfies HostFailure);

  const bridge: HostBridge = {
    stateLoad: () => invokeEntry<SharedStateMap>('state_load'),
    statePatch: (patch) => invokeEntry<SharedStateMap>('state_patch', { patch }),
    centralsLoad: () => invokeEntry<CentralPrefsSnapshot>('centrals_load'),
    bootStatus: () => invokeEntry<BootStatus>('boot_status'),
    bootRetry: () => invokeEntry<BootStatus>('boot_retry'),
    centralSwitch: () => unsupported('centralSwitch'),
    centralForget: () => unsupported('centralForget'),
    moduleInstallUrl: () => unsupported('moduleInstallUrl'),
    moduleInstallBytes: () => unsupported('moduleInstallBytes'),
    moduleSetEnabled: () => unsupported('moduleSetEnabled'),
    modulesList: () => invokeEntry<ModuleView[]>('modules_list'),
    uiModulesList: () => invokeEntry<SyncedUiModule[]>('ui_modules_list'),
    moduleWebTarget: (id) => invokeEntry<SyncedUiModule | null>('module_web_target', { id }),
    moduleVersion: () => invokeEntry<{ peer: unknown; central: unknown }>('module_version'),
    permissionsPending: () => invokeEntry<PendingApprovalRequest[]>('permissions_pending'),
    permissionResolve: (requestId: string, decision: RuntimeApprovalDecision) =>
      invokeEntry<boolean>('permission_resolve', { requestId, decision }),
    permissionSetGrant: (
      packageId: string,
      permission: string,
      decision: PermissionDecision,
    ) => invokeEntry<ModuleReport>('permission_set_grant', { packageId, permission, decision }),
    permissionEnsure: (
      packageId: string,
      permission: string,
      opts?: { mode?: PermissionEnsureMode; detail?: string; guide?: boolean },
    ) =>
      invokeEntry<PermissionEnsureResponse>('permission_ensure', {
        packageId,
        permission,
        mode: opts?.mode ?? null,
        detail: opts?.detail ?? null,
        guide: opts?.guide ?? false,
      }),
    syncModules: () => invokeEntry<ModuleSyncState>('sync_modules'),
    subscribeHostEvents: async (onFrame) => {
      const g = ensureGlobals();
      eventListener = onFrame;
      g?.RideAndroidEntryHost?.subscribeHostEvents?.();
    },
    openEntryWindow: async (opts) => openAndroidEntryWindow(opts),
    pickModuleArchive: async () => null,
  };
  if (existingHost) {
    bridgeCache.set(existingHost, bridge);
  }
  return bridge;
}
