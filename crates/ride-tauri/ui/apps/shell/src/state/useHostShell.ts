import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useLocation, useNavigate } from 'react-router';
import {
  detectPlatform,
  setMediaStreamProxy,
  type BootStatus,
  type BundleCatalogConfig,
  type BundleModulesUpdatedEvent,
  type BundleSyncState,
  type BundleView,
  type DaemonEntry,
  type HostEventFrame,
  type HostFailure,
  type SyncedUiModule,
} from '@ride/sdk';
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
  /** Whether `bundles` holds a real listing yet (vs the initial empty
   *  state): the first loaded listing is what "already pending at load"
   *  means, even when that listing is legitimately empty. */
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
  const [bundles, setBundles] = useState<BundleView[]>([]);
  const [bundlesLoaded, setBundlesLoaded] = useState(false);
  const [bundleCatalog, setBundleCatalog] = useState<BundleCatalogConfig>({
    aliases: {},
  });
  const [uiModules, setUiModules] = useState<SyncedUiModule[]>([]);
  const [bundleSync, setBundleSync] = useState<BundleSyncState>({ phase: 'connecting' });
  const [lastModulesUpdate, setLastModulesUpdate] = useState<
    (BundleModulesUpdatedEvent & { seq: number }) | null
  >(null);
  const [error, setError] = useState<HostFailure | null>(null);
  const [theme, setThemeState] = useState<ThemePreference>(() => readInitialThemePreference());
  const [locale, setLocaleState] = useState<LocalePreference>('system');
  const [rememberedNav, setRememberedNav] = useState<NavDestination | null>(null);

  const prevConnectionReadyRef = useRef(false);
  const uiModulesRevisionRef = useRef(0);
  const modulesUpdateSeqRef = useRef(0);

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
      case 'bundles':
        // The watch's initial `None` arrives as a `data: null` frame
        // before any real listing exists; only an actual listing may
        // mark bundles loaded (and thereby establish the pending-toast
        // baseline).
        if (frame.data !== null && frame.data !== undefined) {
          setBundles(frame.data);
          setBundlesLoaded(true);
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
        if (frame.data.phase === 'ready') {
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
      setBundles(list);
      setBundlesLoaded(true);
    }
    if (cat) setBundleCatalog(cat);
    if (uiMods && uiModulesRevisionRef.current === revBefore) {
      setUiModules(uiMods);
    }
  }, [bridge]);

  useEffect(() => {
    if (ready && connectionReady && !prevConnectionReadyRef.current) {
      void syncUiAndBundles();
    }
    prevConnectionReadyRef.current = connectionReady;
  }, [ready, connectionReady, syncUiAndBundles]);

  const hydrateBootStatus = useCallback(
    async (status: BootStatus) => {
      if (!status.ready) {
        setReady(false);
        setConnectionReady(false);
        setUrl(status.url);
        setBundleSync(status.bundle_sync);
        setError(status.error ?? null);
        setBundles([]);
        setBundlesLoaded(false);
        setUiModules([]);
        return;
      }
      const connReady = deriveConnectionReady(status);
      setReady(true);
      setConnectionReady(connReady);
      setUrl(status.url);
      setBundleSync(status.bundle_sync);
      setError(null);
      if (Array.isArray(status.ui_modules)) {
        setUiModules(status.ui_modules);
      }
      if (Array.isArray(status.bundles)) {
        setBundles(status.bundles);
        setBundlesLoaded(true);
      }
      await bridge.subscribeHostEvents(handleEvent);
      await syncUiAndBundles();
    },
    [bridge, handleEvent, syncUiAndBundles],
  );

  const runBootAttempt = useCallback(
    async (fetchStatus: () => Promise<BootStatus>) => {
      setBooting(true);
      setError(null);
      setBundleSync({ phase: 'connecting' });
      try {
        await hydrateBootStatus(await fetchStatus());
      } catch (err) {
        setError(asHostFailure(err));
        setReady(false);
        setConnectionReady(false);
        setBundles([]);
        setBundlesLoaded(false);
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
        if (detectPlatform() === 'linux' && bridge.mediaStreamInfo) {
          const proxyInfo = await bridge.mediaStreamInfo().catch(() => null);
          setMediaStreamProxy(proxyInfo);
        }
        const [prefs, status] = await Promise.all([bridge.prefsLoad(), bridge.bootStatus()]);
        const themePref: ThemePreference =
          prefs.theme === 'light' || prefs.theme === 'dark' ? prefs.theme : 'system';
        const localePref: LocalePreference =
          prefs.locale === 'en' || prefs.locale === 'zh' ? prefs.locale : 'system';
        setThemeState(themePref);
        setLocaleState(localePref);
        void i18n.changeLanguage(resolveLocale(localePref));
        setDaemons(prefs.daemons);
        setRemoteUrl(prefs.current);
        return status;
      }),
    [bridge, runBootAttempt],
  );

  useEffect(() => {
    void boot();
  }, [boot]);

  const retryBoot = useCallback(
    () => runBootAttempt(() => (bridge.bootRetry ? bridge.bootRetry() : bridge.bootStatus())),
    [bridge, runBootAttempt],
  );

  const setTheme = useCallback(
    async (next: ThemePreference) => {
      setThemeState(next);
      await bridge.prefsSave('theme', next);
    },
    [bridge],
  );

  const setLocale = useCallback(
    async (next: LocalePreference) => {
      setLocaleState(next);
      void i18n.changeLanguage(resolveLocale(next));
      await bridge.prefsSave('locale', next);
    },
    [bridge],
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
      setConnectionReady(state.phase === 'ready');
      setBundleSync(state);
      await refreshBundles();
    } catch (err) {
      const failure = asHostFailure(err);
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
        const prefs = await bridge.prefsLoad();
        const connReady = deriveConnectionReady(status);
        setDaemons(prefs.daemons);
        setRemoteUrl(prefs.current);
        setReady(status.ready);
        setConnectionReady(connReady);
        setUrl(status.url);
        setBundleSync(status.bundle_sync);
        setError(null);
        uiModulesRevisionRef.current += 1;
        setBundles([]);
        setBundlesLoaded(false);
        setUiModules([]);
        setRememberedNav(null);
        if (locationRef.current.pathname.startsWith('/m/')) {
          navigateRef.current('/daemon', { replace: true });
        }
        await bridge.subscribeHostEvents(handleEvent);
        await syncUiAndBundles();
        return null;
      } catch (err) {
        return asHostFailure(err);
      }
    },
    [bridge, handleEvent, syncUiAndBundles],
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
    switchDaemon,
    forgetDaemon,
    refreshBundles,
    setBundleSync,
  };
}
