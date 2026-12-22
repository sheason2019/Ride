import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useLocation, useNavigate } from 'react-router';
import type {
  BootStatus,
  BundleCatalogConfig,
  BundleModulesUpdatedEvent,
  BundleSyncState,
  BundleView,
  ConnectionState,
  DaemonEntry,
  HostEventFrame,
  HostFailure,
  SyncedUiModule,
} from './hostTypes';
import type { SharedStateMap } from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import i18n, { resolveLocale, type LocalePreference } from '../i18n';
import { asHostFailure, getDefaultHostBridge, type HostBridge } from './hostBridge';
import {
  collectSortedModuleRoutes,
  electDefaultRoute,
  makeAppPathFromNav,
  matchNavForWorkspaceLocation,
  parseWorkspaceLocation,
  type NavDestination,
  type ResolvedModuleRoute,
} from './moduleRoutes';

export type { NavDestination, ResolvedModuleRoute } from './moduleRoutes';

const EMPTY_BUNDLES: BundleView[] = [];

export interface HostShellState {
  booting: boolean;
  ready: boolean;
  connectionReady: boolean;
  hasAvailableRoutes: boolean;
  canEnterWorkspace: boolean;
  daemonPageOpen: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  bundlesLoaded: boolean;
  bundleCatalog: BundleCatalogConfig;
  uiModules: SyncedUiModule[];
  sidebarRoutes: ResolvedModuleRoute[];
  settingsRoutes: ResolvedModuleRoute[];
  bundleSync: BundleSyncState;
  lastModulesUpdate: (BundleModulesUpdatedEvent & { seq: number }) | null;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  sharedState: SharedStateMap;
  activeNav: NavDestination | null;
  defaultNav: NavDestination | null;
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
  return status.ready && status.bundle_sync.phase === 'ready';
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
  const [daemons, setDaemons] = useState<DaemonEntry[]>([]);
  const [rawBundles, setRawBundles] = useState<BundleView[] | null>(null);
  const [bundleCatalog, setBundleCatalog] = useState<BundleCatalogConfig>({
    aliases: {},
  });
  const [uiModules, setUiModules] = useState<SyncedUiModule[]>([]);
  const [bundleSync, setBundleSync] = useState<BundleSyncState>({ phase: 'connecting' });
  const [lastModulesUpdate, setLastModulesUpdate] = useState<
    (BundleModulesUpdatedEvent & { seq: number }) | null
  >(null);
  const [error, setError] = useState<HostFailure | null>(null);
  const [rawSharedState, setRawSharedState] = useState<SharedStateMap | null>(null);
  const [rememberedNav, setRememberedNav] = useState<NavDestination | null>(null);

  const sharedState = useMemo<SharedStateMap>(
    () =>
      rawSharedState ?? {
        theme: readInitialThemePreference(),
        locale: 'system',
      },
    [rawSharedState],
  );
  const bundles = rawBundles ?? EMPTY_BUNDLES;
  const bundlesLoaded = rawBundles !== null;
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
  const daemonPageOpen =
    location.pathname === '/' ||
    location.pathname === '/daemon' ||
    location.pathname === '/daemon/detail' ||
    location.pathname.startsWith('/daemon/modules/');

  const sidebarRoutes = useMemo(
    () => collectSortedModuleRoutes(uiModules, 'sidebar'),
    [uiModules],
  );
  const settingsRoutes = useMemo(
    () => collectSortedModuleRoutes(uiModules, 'settings_tab'),
    [uiModules],
  );
  const allNavRoutes = useMemo(
    () => [...sidebarRoutes, ...settingsRoutes],
    [sidebarRoutes, settingsRoutes],
  );
  const defaultNav = useMemo(
    () =>
      electDefaultRoute({
        sidebarRoutes,
        settingsRoutes,
        rememberedRoute: null,
      }),
    [sidebarRoutes, settingsRoutes],
  );
  const hasAvailableRoutes = allNavRoutes.length > 0;
  const canEnterWorkspace = connectionReady && hasAvailableRoutes;

  const activeNav = useMemo<NavDestination | null>(() => {
    if (workspaceLoc && uiModules.some((m) => m.id === workspaceLoc.moduleId)) {
      return matchNavForWorkspaceLocation(workspaceLoc.moduleId, workspaceLoc.pathOnly, allNavRoutes);
    }
    return defaultNav;
  }, [workspaceLoc, uiModules, allNavRoutes, defaultNav]);

  const setActiveNav = useCallback(
    (next: NavDestination) => {
      setRememberedNav(next);
      const appPath = makeAppPathFromNav(next, allNavRoutes);
      if (locationRef.current.pathname.startsWith('/m/') && appPath) {
        navigateRef.current(appPath);
      }
    },
    [allNavRoutes],
  );

  // Canonicalize bare root '/' to '/daemon'; unknown routes stay untouched so 404 renders cleanly.
  useEffect(() => {
    if (location.pathname === '/') {
      navigateRef.current('/daemon', { replace: true });
    }
  }, [location.pathname]);

  // Remember the active workspace route once mounted, without ever redirecting unmounted routes.
  useEffect(() => {
    if (allNavRoutes.length === 0) {
      if (rememberedNav !== null) {
        setRememberedNav(null);
      }
      return;
    }
    if (!workspaceLoc || !connectionReady) return;
    if (uiModules.some((m) => m.id === workspaceLoc.moduleId)) {
      const matched = matchNavForWorkspaceLocation(
        workspaceLoc.moduleId,
        workspaceLoc.pathOnly,
        allNavRoutes,
      );
      if (rememberedNav !== matched) {
        setRememberedNav(matched);
      }
    }
  }, [workspaceLoc, connectionReady, uiModules, allNavRoutes, rememberedNav]);

  const openDaemonPage = useCallback((detail = false, moduleId?: string) => {
    if (moduleId) {
      navigateRef.current(`/daemon/modules/${encodeURIComponent(moduleId)}`);
      return;
    }
    navigateRef.current(detail ? '/daemon/detail' : '/daemon');
  }, []);

  const enterWorkspace = useCallback(() => {
    if (!connectionReady || !hasAvailableRoutes) return;
    const targetNav = electDefaultRoute({
      sidebarRoutes,
      settingsRoutes,
      rememberedRoute: rememberedNav,
    });
    const appPath = targetNav ? makeAppPathFromNav(targetNav, allNavRoutes) : null;
    if (appPath) {
      navigateRef.current(appPath);
    }
  }, [connectionReady, hasAvailableRoutes, sidebarRoutes, settingsRoutes, rememberedNav, allNavRoutes]);

  const handleEvent = useCallback((frame: HostEventFrame) => {
    switch (frame.type) {
      case 'shared_state': {
        setRawSharedState(frame.data?.state ?? {});
        break;
      }
      case 'bundles':
        if (frame.data !== null && frame.data !== undefined) {
          setRawBundles(frame.data);
        }
        break;
      case 'ui_modules':
        uiModulesRevisionRef.current += 1;
        setUiModules(frame.data ?? []);
        break;
      case 'bundle_modules_updated':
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
      case 'bundle_sync':
        setBundleSync(frame.data);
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

  const syncUiAndBundles = useCallback(async () => {
    const revBefore = uiModulesRevisionRef.current;
    const [list, uiMods, cat] = await Promise.all([
      bridge.bundlesList().catch(() => null),
      bridge.uiModulesList?.().catch(() => null) ?? Promise.resolve(null),
      bridge.bundleCatalog?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    if (list) {
      setRawBundles(list);
    }
    if (cat) setBundleCatalog(cat);
    if (uiMods && uiModulesRevisionRef.current === revBefore) {
      setUiModules(uiMods);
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
        setBundleSync(status.bundle_sync);
        setError(status.error ?? null);
        setRawBundles(null);
        setUiModules([]);
        return;
      }
      const connReady = deriveConnectionReady(status);
      connectionPhaseRef.current = connReady ? 'connected' : 'syncing';
      setReady(true);
      setConnectionReady(connReady);
      setUrl(status.url);
      setBundleSync(status.bundle_sync);
      setError(null);
      if (Array.isArray(status.ui_modules)) {
        setUiModules(status.ui_modules);
      }
      if (Array.isArray(status.bundles)) {
        setRawBundles(status.bundles);
      }
      await subscribeHostEventsOnce(false);
      await syncUiAndBundles();
    },
    [subscribeHostEventsOnce, syncUiAndBundles],
  );

  const runBootAttempt = useCallback(
    async (fetchStatus: () => Promise<BootStatus>) => {
      setBooting(true);
      setError(null);
      setBundleSync({ phase: 'connecting' });
      try {
        await hydrateBootStatus(await fetchStatus());
      } catch (err) {
        connectionPhaseRef.current = 'error';
        setError(asHostFailure(err));
        setReady(false);
        setConnectionReady(false);
        setRawBundles(null);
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
        const [initialState, daemonPrefs, status] = await Promise.all([
          bridge.stateLoad(),
          bridge.daemonsLoad(),
          bridge.bootStatus(),
        ]);
        setRawSharedState(initialState);
        setDaemons(daemonPrefs.daemons);
        setRemoteUrl(daemonPrefs.current);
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
    async (entries: Record<string, unknown>, caller?: string | null): Promise<SharedStateMap> => {
      const next = await bridge.statePatch(entries, caller);
      setRawSharedState(next);
      return next;
    },
    [bridge],
  );

  const setTheme = useCallback(
    async (next: ThemePreference) => {
      await patchSharedState({ theme: next });
    },
    [patchSharedState],
  );

  const setLocale = useCallback(
    async (next: LocalePreference) => {
      await patchSharedState({ locale: next });
    },
    [patchSharedState],
  );

  const refreshBundles = useCallback(async () => {
    if (!ready) {
      return;
    }
    await syncUiAndBundles();
  }, [ready, syncUiAndBundles]);

  const retrySync = useCallback(async () => {
    if (!ready) {
      await retryBoot();
      return;
    }
    setError(null);
    try {
      const state = await bridge.syncBundles();
      const connected = state.phase === 'ready';
      connectionPhaseRef.current = connected ? 'connected' : 'syncing';
      setConnectionReady(connected);
      setBundleSync(state);
      await refreshBundles();
    } catch (err) {
      const failure = asHostFailure(err);
      connectionPhaseRef.current = 'error';
      setConnectionReady(false);
      setBundleSync({ phase: 'error', message: failure.message });
      await refreshBundles();
    }
  }, [ready, retryBoot, bridge, refreshBundles]);

  const reconnectDaemon = useCallback(async () => {
    if (!ready) {
      await retryBoot();
      return;
    }
    try {
      await bridge.daemonReconnect?.();
    } catch {
      // retrySync below surfaces connection state
    }
    await retrySync();
  }, [ready, retryBoot, bridge, retrySync]);

  const switchDaemon = useCallback(
    async (targetUrl: string, secret?: string | null): Promise<HostFailure | null> => {
      try {
        const status = await bridge.daemonSwitch(targetUrl, secret ?? null);
        const daemonPrefs = await bridge.daemonsLoad();
        const connReady = deriveConnectionReady(status);
        connectionPhaseRef.current = !status.ready
          ? 'disconnected'
          : connReady
            ? 'connected'
            : 'syncing';
        setDaemons(daemonPrefs.daemons);
        setRemoteUrl(daemonPrefs.current);
        setReady(status.ready);
        setConnectionReady(connReady);
        setUrl(status.url);
        setBundleSync(status.bundle_sync);
        setError(null);
        uiModulesRevisionRef.current += 1;
        setRawBundles(null);
        setUiModules([]);
        setRememberedNav(null);
        if (locationRef.current.pathname.startsWith('/m/')) {
          navigateRef.current('/daemon', { replace: true });
        }
        await subscribeHostEventsOnce(true);
        await syncUiAndBundles();
        return null;
      } catch (err) {
        return asHostFailure(err);
      }
    },
    [bridge, subscribeHostEventsOnce, syncUiAndBundles],
  );

  const forgetDaemon = useCallback(
    async (targetUrl: string) => {
      const next = await bridge.daemonForget(targetUrl);
      setDaemons(next);
    },
    [bridge],
  );

  return {
    bridge,
    booting,
    ready,
    connectionReady,
    hasAvailableRoutes,
    canEnterWorkspace,
    daemonPageOpen,
    url,
    remoteUrl,
    daemons,
    bundles,
    bundlesLoaded,
    bundleCatalog,
    uiModules,
    sidebarRoutes,
    settingsRoutes,
    bundleSync,
    lastModulesUpdate,
    error,
    theme,
    locale,
    sharedState,
    activeNav,
    defaultNav,
    workspaceLoc,
    setActiveNav,
    openDaemonPage,
    enterWorkspace,
    boot,
    retryBoot,
    retrySync,
    reconnectDaemon,
    setTheme,
    setLocale,
    patchSharedState,
    switchDaemon,
    forgetDaemon,
    refreshBundles,
    setBundleSync,
  };
}
