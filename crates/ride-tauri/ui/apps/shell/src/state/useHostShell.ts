import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useLocation, useNavigate } from 'react-router';
import {
  resolveUiModuleTitle,
  type BootStatus,
  type ModulesUpdatedEvent,
  type ModuleSyncState,
  type ModuleView,
  type ConnectionState,
  type CentralEntry,
  type CentralStatusMap,
  type HostEventFrame,
  type HostFailure,
  type PendingApprovalRequest,
  type PermissionGuideNotice,
  type RuntimeApprovalDecision,
  type SharedStateMap,
  type SyncedUiModule,
  type UpdateChannel,
} from './hostTypes';
import type { RideShellPreferences } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import i18n, { resolveLocale, type LocalePreference } from '../i18n';
import {
  consumeAndroidInitialHashRoute,
  getDedicatedEntryContext,
} from './androidEntryBridge';
import { asHostFailure, getDefaultHostBridge, type HostBridge } from './hostBridge';
import {
  makeModuleAppPath,
  parseAppRoute,
  parseWorkspaceLocation,
} from './moduleRoutes';

const EMPTY_MODULES: ModuleView[] = [];
const EMPTY_PENDING_PERMISSIONS: PendingApprovalRequest[] = [];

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

function updateChannelFromState(state: SharedStateMap): UpdateChannel | null {
  return state.update_channel === 'stable' || state.update_channel === 'beta'
    ? state.update_channel
    : null;
}

function deriveConnectionReady(status: BootStatus): boolean {
  if (typeof status.connection_ready === 'boolean') {
    return status.connection_ready;
  }
  return status.ready && status.module_sync.phase === 'ready';
}

export function useHostShell(customBridge?: HostBridge) {
  const bridgeRef = useRef<HostBridge | null>(null);
  if (bridgeRef.current === null) {
    bridgeRef.current = customBridge ?? getDefaultHostBridge();
  }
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
  const [centralStatuses, setCentralStatuses] = useState<CentralStatusMap>({});
  const [rawModules, setRawModules] = useState<ModuleView[] | null>(null);
  const [pendingPermissions, setPendingPermissions] = useState<PendingApprovalRequest[]>(
    EMPTY_PENDING_PERMISSIONS,
  );
  const [uiModules, setUiModules] = useState<SyncedUiModule[]>([]);
  const [uiModulesLoaded, setUiModulesLoaded] = useState(false);
  const [moduleSync, setModuleSync] = useState<ModuleSyncState>({ phase: 'connecting' });
  const [lastModulesUpdate, setLastModulesUpdate] = useState<
    (ModulesUpdatedEvent & { seq: number }) | null
  >(null);
  const [lastPermissionGuide, setLastPermissionGuide] = useState<
    (PermissionGuideNotice & { seq: number }) | null
  >(null);
  const [error, setError] = useState<HostFailure | null>(null);
  const [rawSharedState, setRawSharedState] = useState<SharedStateMap | null>(null);

  const modules = rawModules ?? EMPTY_MODULES;
  const modulesLoaded = rawModules !== null;
  const sharedStateLoaded = rawSharedState !== null;
  const theme = rawSharedState ? themeFromState(rawSharedState) : readInitialThemePreference();
  const locale = rawSharedState ? localeFromState(rawSharedState) : 'system';
  const updateChannel = rawSharedState ? updateChannelFromState(rawSharedState) : null;

  const connectionPhaseRef = useRef<'unknown' | ConnectionState['phase']>('unknown');
  const subscribedBridgeRef = useRef<HostBridge | null>(null);
  const uiModulesRevisionRef = useRef(0);
  const modulesUpdateSeqRef = useRef(0);
  const permissionGuideSeqRef = useRef(0);
  const syncGenRef = useRef(0);
  const resubscribeRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    if (rawSharedState === null) return;
    void i18n.changeLanguage(resolveLocale(locale));
  }, [rawSharedState, locale]);

  useEffect(() => {
    if (!bridge.subscribeCentralStatuses) return;
    let alive = true;
    void bridge
      .subscribeCentralStatuses((statuses) => {
        if (alive && statuses) {
          setCentralStatuses(statuses);
        }
      })
      .catch((err) => {
        console.warn('[useHostShell] subscribeCentralStatuses failed:', err);
      });
    return () => {
      alive = false;
    };
  }, [bridge]);

  const workspaceLoc = useMemo(
    () => parseWorkspaceLocation(location.pathname, location.search),
    [location.pathname, location.search],
  );

  const dedicatedEntry = useMemo(() => getDedicatedEntryContext(), []);

  // Canonicalize bare root '/' and legacy /settings aliases (or consume a
  // pending Android hash route / dedicated entry module path); unknown routes
  // stay untouched so 404 renders cleanly.
  useEffect(() => {
    if (!dedicatedEntry) {
      const pendingRoute = consumeAndroidInitialHashRoute();
      if (pendingRoute) {
        navigateRef.current(pendingRoute, { replace: true });
        return;
      }
    }
    const parsed = parseAppRoute(location.pathname, location.search);
    if (parsed.tier === 'root') {
      const target = dedicatedEntry
        ? makeModuleAppPath(dedicatedEntry.moduleId, dedicatedEntry.initialSubPath || '/')
        : '/central';
      navigateRef.current(target, { replace: true });
    } else if (
      parsed.tier === 'central' &&
      (location.pathname === '/settings' || location.pathname === '/settings/modules')
    ) {
      navigateRef.current(parsed.canonicalPath, { replace: true });
    }
  }, [location.pathname, location.search, dedicatedEntry]);

  const openCentralPage = useCallback((detail = false, moduleId?: string, permission?: string) => {
    if (moduleId) {
      const base = `/central/modules/${encodeURIComponent(moduleId)}`;
      navigateRef.current(
        permission ? `${base}?permission=${encodeURIComponent(permission)}` : base,
      );
      return;
    }
    navigateRef.current(detail ? '/central/detail' : '/central');
  }, []);

  const openEntry = useCallback(
    (moduleId: string) => {
      if (!connectionReady) return;
      const targetMod = uiModules.find((m) => m.id === moduleId);
      if (!targetMod) return;
      if (bridge.openEntryWindow) {
        void bridge
          .openEntryWindow({
            centralKey: remoteUrl,
            moduleId: targetMod.id,
            subPath: '/',
            title: resolveUiModuleTitle(targetMod, i18n.language),
          })
          .then((opened) => {
            if (!opened) {
              navigateRef.current(makeModuleAppPath(moduleId, '/'));
            }
          })
          .catch((err) => {
            console.warn('[useHostShell] openEntryWindow failed:', err);
            navigateRef.current(makeModuleAppPath(moduleId, '/'));
          });
        return;
      }
      navigateRef.current(makeModuleAppPath(moduleId, '/'));
    },
    [bridge, connectionReady, remoteUrl, uiModules],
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
      case 'permission_guide':
        if (frame.data) {
          setLastPermissionGuide({
            ...frame.data,
            seq: ++permissionGuideSeqRef.current,
          });
        }
        break;
      case 'ui_modules':
        uiModulesRevisionRef.current += 1;
        setUiModules(frame.data ?? []);
        setUiModulesLoaded(true);
        break;
      case 'modules_updated':
        uiModulesRevisionRef.current += 1;
        setUiModules(frame.data.ui_modules ?? []);
        setUiModulesLoaded(true);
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
      case 'stream_end':
        if (frame.reason !== 'replaced' && frame.reason !== 'boot_failed') {
          subscribedBridgeRef.current = null;
          resubscribeRef.current?.();
        } else if (frame.reason === 'boot_failed') {
          subscribedBridgeRef.current = null;
        }
        break;
      default:
        break;
    }
  }, []);

  const syncUiAndModules = useCallback(async () => {
    const gen = syncGenRef.current;
    const revBefore = uiModulesRevisionRef.current;
    const [list, uiMods, pending] = await Promise.all([
      bridge.modulesList().catch((err) => {
        console.warn('[useHostShell] modulesList failed:', err);
        return null;
      }),
      bridge.uiModulesList?.().catch((err) => {
        console.warn('[useHostShell] uiModulesList failed:', err);
        return null;
      }) ?? Promise.resolve(null),
      bridge.permissionsPending?.().catch((err) => {
        console.warn('[useHostShell] permissionsPending failed:', err);
        return null;
      }) ?? Promise.resolve(null),
    ]);
    if (syncGenRef.current !== gen) return;
    if (list) {
      setRawModules(list);
    }
    if (uiModulesRevisionRef.current === revBefore) {
      if (uiMods) {
        setUiModules(uiMods);
      }
      setUiModulesLoaded(true);
    } else if (!bridge.uiModulesList) {
      setUiModulesLoaded(true);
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
  resubscribeRef.current = () => {
    void subscribeHostEventsOnce(true).catch(() => {});
  };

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
        setUiModulesLoaded(false);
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
        setUiModulesLoaded(true);
      } else {
        setUiModulesLoaded(false);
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
        setUiModulesLoaded(false);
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

  useEffect(() => {
    if (!dedicatedEntry || typeof window === 'undefined') return undefined;
    const onReconnected = () => {
      subscribedBridgeRef.current = null;
      void boot();
    };
    window.addEventListener('ride:entry-host-reconnected', onReconnected);
    return () => window.removeEventListener('ride:entry-host-reconnected', onReconnected);
  }, [dedicatedEntry, boot]);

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

  const setUpdateChannel = useCallback(
    async (next: UpdateChannel): Promise<UpdateChannel> => {
      const updated = await patchSharedState({ update_channel: next });
      return updateChannelFromState(updated) ?? next;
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
      const ok = await bridge.permissionResolve(requestId, decision);
      if (ok) {
        setPendingPermissions((prev) => prev.filter((item) => item.request_id !== requestId));
      } else if (bridge.permissionsPending) {
        const refreshed = await bridge.permissionsPending().catch(() => null);
        if (Array.isArray(refreshed)) {
          setPendingPermissions(refreshed);
        }
      }
      if (ok && (decision === 'allow_always' || decision === 'deny_always')) {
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

  const switchCentral = useCallback(
    async (targetUrl: string, secret?: string | null): Promise<HostFailure | null> => {
      syncGenRef.current += 1;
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
        setUiModulesLoaded(false);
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
    sharedStateLoaded,
    url,
    remoteUrl,
    centrals,
    centralStatuses,
    modules,
    modulesLoaded,
    pendingPermissions,
    uiModules,
    uiModulesLoaded,
    moduleSync,
    lastModulesUpdate,
    lastPermissionGuide,
    error,
    theme,
    locale,
    updateChannel,
    workspaceLoc,
    openCentralPage,
    openEntry,
    boot,
    retryBoot,
    retrySync,
    setTheme,
    setLocale,
    setUpdateChannel,
    switchCentral,
    forgetCentral,
    refreshModules,
    resolvePermission,
    setModuleSync,
  };
}
