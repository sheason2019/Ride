import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useLocation, useNavigate } from 'react-router';
import type {
  BootStatus,
  ModulesUpdatedEvent,
  ModuleSyncState,
  ModuleView,
  ConnectionState,
  CentralEntry,
  HostEventFrame,
  HostFailure,
  PendingApprovalRequest,
  RuntimeApprovalDecision,
  SharedStateMap,
  SyncedUiModule,
} from './hostTypes';
import type { RideShellPreferences } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import i18n, { resolveLocale, type LocalePreference } from '../i18n';
import { asHostFailure, getDefaultHostBridge, type HostBridge } from './hostBridge';
import {
  makeModuleAppPath,
  parseWorkspaceLocation,
} from './moduleRoutes';

const EMPTY_MODULES: ModuleView[] = [];
const EMPTY_PENDING_PERMISSIONS: PendingApprovalRequest[] = [];

export interface HostShellState {
  booting: boolean;
  ready: boolean;
  connectionReady: boolean;
  centralPageOpen: boolean;
  url: string;
  remoteUrl: string;
  centrals: CentralEntry[];
  modules: ModuleView[];
  modulesLoaded: boolean;
  pendingPermissions: PendingApprovalRequest[];
  uiModules: SyncedUiModule[];
  moduleSync: ModuleSyncState;
  lastModulesUpdate: (ModulesUpdatedEvent & { seq: number }) | null;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  workspaceLoc: { moduleId: string; pathOnly: string; subPath: string } | null;
}

function readInitialThemePreference(): ThemePreference {
  try {
    if (typeof localStorage !== 'undefined') {
      const saved = localStorage.getItem('ride.theme');
      if (saved === 'light' || saved === 'dark' || saved === 'system') {
        return saved;
      }
    }
  } catch {
    // ignore storage errors in restricted contexts
  }
  return 'system';
}

function themeFromState(state: SharedStateMap): ThemePreference {
  return state.theme === 'light' || state.theme === 'dark' ? state.theme : 'system';
}

function localeFromState(state: SharedStateMap): LocalePreference {
  return state.locale === 'en' || state.locale === 'zh' ? state.locale : 'system';
}

function deriveConnectionReady(status: BootStatus): boolean {
  if (typeof status.connection_ready === 'boolean') {
    return status.connection_ready;
  }
  return status.ready && status.module_sync.phase === 'ready';
}

export function useHostShell(customBridge?: HostBridge) {
  const bridgeRef = useRef<HostBridge>(customBridge ?? getDefaultHostBridge());
  const bridge = bridgeRef.current;
  const location = useLocation();
  const navigate = useNavigate();
  const locationRef = useRef(location);
  locationRef.current = location;
  const navigateRef = useRef(navigate);
  navigateRef.current = navigate;

  const [booting, setBooting] = useState(true);
  const [ready, setReady] = useState(false);
  const [connectionReady, setConnectionReady] = useState(false);
  const [url, setUrl] = useState('');
  const [remoteUrl, setRemoteUrl] = useState('');
  const [centrals, setCentrals] = useState<CentralEntry[]>([]);
  const [rawModules, setRawModules] = useState<ModuleView[] | null>(null);
  const [pendingPermissions, setPendingPermissions] = useState<PendingApprovalRequest[]>(
    EMPTY_PENDING_PERMISSIONS,
  );
  const [uiModules, setUiModules] = useState<SyncedUiModule[]>([]);
  const [moduleSync, setModuleSync] = useState<ModuleSyncState>({ phase: 'connecting' });
  const [lastModulesUpdate, setLastModulesUpdate] = useState<
    (ModulesUpdatedEvent & { seq: number }) | null
  >(null);
  const [error, setError] = useState<HostFailure | null>(null);
  const [rawSharedState, setRawSharedState] = useState<SharedStateMap | null>(null);

  const modules = rawModules ?? EMPTY_MODULES;
  const modulesLoaded = rawModules !== null;
  const theme = rawSharedState ? themeFromState(rawSharedState) : readInitialThemePreference();
  const locale = rawSharedState ? localeFromState(rawSharedState) : 'system';

  const connectionPhaseRef = useRef<'unknown' | ConnectionState['phase']>('unknown');
  const subscribedBridgeRef = useRef<HostBridge | null>(null);
  const uiModulesRevisionRef = useRef(0);
  const modulesUpdateSeqRef = useRef(0);

  useEffect(() => {
    if (rawSharedState === null) return;
    void i18n.changeLanguage(resolveLocale(locale));
  }, [rawSharedState, locale]);

  const workspaceLoc = useMemo(
    () => parseWorkspaceLocation(location.pathname, location.search),
    [location.pathname, location.search],
  );
  const centralPageOpen =
    location.pathname === '/' ||
    location.pathname === '/central' ||
    location.pathname === '/central/detail' ||
    location.pathname.startsWith('/central/modules/');

  // Canonicalize bare root '/' to '/central'; unknown routes stay untouched so 404 renders cleanly.
  useEffect(() => {
    if (location.pathname === '/') {
      navigateRef.current('/central', { replace: true });
    }
  }, [location.pathname]);

  const openCentralPage = useCallback((detail = false, moduleId?: string) => {
    if (moduleId) {
      navigateRef.current(`/central/modules/${encodeURIComponent(moduleId)}`);
      return;
    }
    navigateRef.current(detail ? '/central/detail' : '/central');
  }, []);

  const openEntry = useCallback(
    (moduleId: string) => {
      if (!connectionReady) return;
      if (!uiModules.some((m) => m.id === moduleId)) return;
      navigateRef.current(makeModuleAppPath(moduleId, '/'));
    },
    [connectionReady, uiModules],
  );

  const handleEvent = useCallback((frame: HostEventFrame) => {
    switch (frame.type) {
      case 'shared_state': {
        setRawSharedState(frame.data?.state ?? {});
        break;
      }
      case 'modules':
        if (frame.data !== null && frame.data !== undefined) {
          setRawModules(frame.data);
        }
        break;
      case 'pending_permissions':
        setPendingPermissions(Array.isArray(frame.data) ? frame.data : EMPTY_PENDING_PERMISSIONS);
        break;
      case 'ui_modules':
        uiModulesRevisionRef.current += 1;
        setUiModules(frame.data ?? []);
        break;
      case 'modules_updated':
        uiModulesRevisionRef.current += 1;
        setUiModules(frame.data.ui_modules ?? []);
        setLastModulesUpdate({
          ...frame.data,
          seq: ++modulesUpdateSeqRef.current,
        });
        break;
      case 'connection_state': {
        connectionPhaseRef.current = frame.data.phase;
        const connected = frame.data.phase === 'connected';
        setConnectionReady(connected);
        if (connected) {
          setError(null);
        } else if (frame.data.phase === 'error') {
          setError({ code: 'transport', message: frame.data.message });
        }
        break;
      }
      case 'module_sync':
        setModuleSync(frame.data);
        if (
          frame.data.phase === 'ready' &&
          connectionPhaseRef.current !== 'disconnected' &&
          connectionPhaseRef.current !== 'error'
        ) {
          connectionPhaseRef.current = 'connected';
          setConnectionReady(true);
          setError(null);
        }
        break;
      case 'error':
        setError(frame.error);
        break;
      default:
        break;
    }
  }, []);

  const syncUiAndModules = useCallback(async () => {
    const revBefore = uiModulesRevisionRef.current;
    const [list, uiMods, pending] = await Promise.all([
      bridge.modulesList().catch(() => null),
      bridge.uiModulesList?.().catch(() => null) ?? Promise.resolve(null),
      bridge.permissionsPending?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    if (list) {
      setRawModules(list);
    }
    if (uiMods && uiModulesRevisionRef.current === revBefore) {
      setUiModules(uiMods);
    }
    if (Array.isArray(pending)) {
      setPendingPermissions(pending);
    }
  }, [bridge]);

  const subscribeHostEventsOnce = useCallback(
    async (force = false) => {
      if (!force && subscribedBridgeRef.current === bridge) return;
      subscribedBridgeRef.current = bridge;
      try {
        await bridge.subscribeHostEvents(handleEvent);
      } catch (err) {
        subscribedBridgeRef.current = null;
        throw err;
      }
    },
    [bridge, handleEvent],
  );

  const hydrateBootStatus = useCallback(
    async (status: BootStatus) => {
      if (!status.ready) {
        connectionPhaseRef.current = status.error ? 'error' : 'disconnected';
        setReady(false);
        setConnectionReady(false);
        setUrl(status.url);
        setModuleSync(status.module_sync);
        setError(status.error ?? null);
        setRawModules(null);
        setPendingPermissions(EMPTY_PENDING_PERMISSIONS);
        setUiModules([]);
        return;
      }
      const connReady = deriveConnectionReady(status);
      connectionPhaseRef.current = connReady ? 'connected' : 'syncing';
      setReady(true);
      setConnectionReady(connReady);
      setUrl(status.url);
      setModuleSync(status.module_sync);
      setError(null);
      if (Array.isArray(status.ui_modules)) {
        setUiModules(status.ui_modules);
      }
      if (Array.isArray(status.modules)) {
        setRawModules(status.modules);
      }
      await subscribeHostEventsOnce(false);
      await syncUiAndModules();
    },
    [subscribeHostEventsOnce, syncUiAndModules],
  );

  const runBootAttempt = useCallback(
    async (fetchStatus: () => Promise<BootStatus>) => {
      setBooting(true);
      setError(null);
      setModuleSync({ phase: 'connecting' });
      try {
        await hydrateBootStatus(await fetchStatus());
      } catch (err) {
        connectionPhaseRef.current = 'error';
        setError(asHostFailure(err));
        setReady(false);
        setConnectionReady(false);
        setRawModules(null);
        setPendingPermissions(EMPTY_PENDING_PERMISSIONS);
        setUiModules([]);
      } finally {
        setBooting(false);
      }
    },
    [hydrateBootStatus],
  );

  const boot = useCallback(
    () =>
      runBootAttempt(async () => {
        const [initialState, centralPrefs, status] = await Promise.all([
          bridge.stateLoad(),
          bridge.centralsLoad(),
          bridge.bootStatus(),
        ]);
        setRawSharedState(initialState);
        setCentrals(centralPrefs.centrals);
        setRemoteUrl(centralPrefs.current);
        return status;
      }),
    [bridge, runBootAttempt],
  );

  const bootedRef = useRef(false);
  useEffect(() => {
    if (bootedRef.current) return;
    bootedRef.current = true;
    void boot();
  }, [boot]);

  const retryBoot = useCallback(
    () => runBootAttempt(() => (bridge.bootRetry ? bridge.bootRetry() : bridge.bootStatus())),
    [bridge, runBootAttempt],
  );

  const patchSharedState = useCallback(
    async (entries: Record<string, unknown>): Promise<SharedStateMap> => {
      const next = await bridge.statePatch(entries);
      setRawSharedState(next);
      return next;
    },
    [bridge],
  );

  const setTheme = useCallback(
    async (next: ThemePreference): Promise<RideShellPreferences> => {
      const updated = await patchSharedState({ theme: next });
      return { theme: themeFromState(updated), locale: localeFromState(updated) };
    },
    [patchSharedState],
  );

  const setLocale = useCallback(
    async (next: LocalePreference): Promise<RideShellPreferences> => {
      const updated = await patchSharedState({ locale: next });
      return { theme: themeFromState(updated), locale: localeFromState(updated) };
    },
    [patchSharedState],
  );

  const refreshModules = useCallback(async () => {
    if (!ready) {
      return;
    }
    await syncUiAndModules();
  }, [ready, syncUiAndModules]);

  const resolvePermission = useCallback(
    async (requestId: string, decision: RuntimeApprovalDecision) => {
      if (!bridge.permissionResolve) return;
      await bridge.permissionResolve(requestId, decision);
      setPendingPermissions((prev) => prev.filter((item) => item.request_id !== requestId));
      if (decision === 'allow_always' || decision === 'deny_always') {
        await syncUiAndModules();
      }
    },
    [bridge, syncUiAndModules],
  );

  const retrySync = useCallback(async () => {
    if (!ready) {
      await retryBoot();
      return;
    }
    setError(null);
    try {
      const state = await bridge.syncModules();
      const connected = state.phase === 'ready';
      connectionPhaseRef.current = connected ? 'connected' : 'syncing';
      setConnectionReady(connected);
      setModuleSync(state);
      await refreshModules();
    } catch (err) {
      const failure = asHostFailure(err);
      connectionPhaseRef.current = 'error';
      setConnectionReady(false);
      setModuleSync({ phase: 'error', message: failure.message });
      await refreshModules();
    }
  }, [ready, retryBoot, bridge, refreshModules]);

  const reconnectCentral = useCallback(async () => {
    if (!ready) {
      await retryBoot();
      return;
    }
    try {
      await bridge.centralReconnect?.();
    } catch {
      // retrySync below surfaces connection state
    }
    await retrySync();
  }, [ready, retryBoot, bridge, retrySync]);

  const switchCentral = useCallback(
    async (targetUrl: string, secret?: string | null): Promise<HostFailure | null> => {
      try {
        const status = await bridge.centralSwitch(targetUrl, secret ?? null);
        const centralPrefs = await bridge.centralsLoad();
        const connReady = deriveConnectionReady(status);
        connectionPhaseRef.current = !status.ready
          ? 'disconnected'
          : connReady
            ? 'connected'
            : 'syncing';
        setCentrals(centralPrefs.centrals);
        setRemoteUrl(centralPrefs.current);
        setReady(status.ready);
        setConnectionReady(connReady);
        setUrl(status.url);
        setModuleSync(status.module_sync);
        setError(null);
        uiModulesRevisionRef.current += 1;
        setRawModules(null);
        setPendingPermissions(EMPTY_PENDING_PERMISSIONS);
        setUiModules([]);
        if (locationRef.current.pathname.startsWith('/m/')) {
          navigateRef.current('/central', { replace: true });
        }
        await subscribeHostEventsOnce(true);
        await syncUiAndModules();
        return null;
      } catch (err) {
        return asHostFailure(err);
      }
    },
    [bridge, subscribeHostEventsOnce, syncUiAndModules],
  );

  const forgetCentral = useCallback(
    async (targetUrl: string) => {
      const next = await bridge.centralForget(targetUrl);
      setCentrals(next);
    },
    [bridge],
  );

  return {
    bridge,
    booting,
    ready,
    connectionReady,
    centralPageOpen,
    url,
    remoteUrl,
    centrals,
    modules,
    modulesLoaded,
    pendingPermissions,
    uiModules,
    moduleSync,
    lastModulesUpdate,
    error,
    theme,
    locale,
    workspaceLoc,
    openCentralPage,
    openEntry,
    boot,
    retryBoot,
    retrySync,
    reconnectCentral,
    setTheme,
    setLocale,
    switchCentral,
    forgetCentral,
    refreshModules,
    resolvePermission,
    setModuleSync,
  };
}
