import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  detectPlatform,
  hostApi,
  isTauriEnvironment,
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
  findActiveModuleRoute,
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
  daemonStartAtDetail: boolean;
  hasEnteredWorkspace: boolean;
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

  const [booting, setBooting] = useState(true);
  const [ready, setReady] = useState(false);
  const [connectionReady, setConnectionReady] = useState(false);
  const [daemonPageOpen, setDaemonPageOpen] = useState(true);
  const [daemonStartAtDetail, setDaemonStartAtDetail] = useState(false);
  const [hasEnteredWorkspace, setHasEnteredWorkspace] = useState(false);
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
  const [activeNav, setActiveNavState] = useState<NavDestination | null>(null);

  const rememberedRouteRef = useRef<NavDestination | null>(null);
  const prevConnectionReadyRef = useRef(false);
  const uiModulesRevisionRef = useRef(0);
  const modulesUpdateSeqRef = useRef(0);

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
        rememberedRoute: rememberedRouteRef.current,
      }),
    [sidebarRoutes, settingsRoutes],
  );
  const hasAvailableRoutes = allNavRoutes.length > 0;
  const canEnterWorkspace = connectionReady && hasAvailableRoutes;

  const setActiveNav = useCallback((next: NavDestination) => {
    rememberedRouteRef.current = next;
    setActiveNavState(next);
  }, []);

  useEffect(() => {
    if (!daemonPageOpen && allNavRoutes.length === 0) {
      rememberedRouteRef.current = null;
      setDaemonPageOpen(true);
      setActiveNavState(null);
      return;
    }
    setActiveNavState((current) => {
      if (current && current.startsWith('mod:')) {
        const stillEnabled = findActiveModuleRoute(current, allNavRoutes);
        if (stillEnabled) return stillEnabled.key;
        return electDefaultRoute({
          sidebarRoutes,
          settingsRoutes,
          rememberedRoute: null,
        });
      }
      return electDefaultRoute({
        sidebarRoutes,
        settingsRoutes,
        rememberedRoute: rememberedRouteRef.current,
      });
    });
    // Route lists only: daemonPageOpen is read, not reacted to, so manual
    // Tier-1/Tier-2 switches never re-run the election.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [allNavRoutes, sidebarRoutes, settingsRoutes]);

  const openDaemonPage = useCallback((detail = false) => {
    setDaemonStartAtDetail(detail);
    setDaemonPageOpen(true);
  }, []);

  const enterWorkspace = useCallback(() => {
    if (!connectionReady || !hasAvailableRoutes) return;
    setDaemonStartAtDetail(false);
    setDaemonPageOpen(false);
    setHasEnteredWorkspace(true);
  }, [connectionReady, hasAvailableRoutes]);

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
          setDaemonPageOpen(true);
        } else if (frame.data.phase === 'disconnected') {
          setDaemonPageOpen(true);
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
    } else if (!connectionReady && prevConnectionReadyRef.current) {
      setDaemonPageOpen(true);
    }
    prevConnectionReadyRef.current = connectionReady;
  }, [ready, connectionReady, syncUiAndBundles]);

  const boot = useCallback(async () => {
    setBooting(true);
    setError(null);
    try {
      if (isTauriEnvironment()) {
        const win = window as unknown as {
          __RIDE_ANDROID_MACHINE_ID__?: string;
          RideAndroidBridge?: { machineId?: () => string };
        };
        const androidMachineId =
          win.RideAndroidBridge?.machineId?.() ?? win.__RIDE_ANDROID_MACHINE_ID__;
        if (androidMachineId) {
          void hostApi.declareMachine(androidMachineId).catch(() => {});
        }
      }
      if (detectPlatform() === 'linux' && bridge.mediaStreamInfo) {
        const proxyInfo = await bridge.mediaStreamInfo().catch(() => null);
        setMediaStreamProxy(proxyInfo);
      }
      const prefs = await bridge.prefsLoad();
      const themePref: ThemePreference =
        prefs.theme === 'light' || prefs.theme === 'dark' ? prefs.theme : 'system';
      const localePref: LocalePreference =
        prefs.locale === 'en' || prefs.locale === 'zh' ? prefs.locale : 'system';
      setThemeState(themePref);
      setLocaleState(localePref);
      void i18n.changeLanguage(resolveLocale(localePref));
      setDaemons(prefs.daemons);
      setRemoteUrl(prefs.current);

      const status = await bridge.bootStart(
        prefs.current ? prefs.current : null,
        prefs.token ? prefs.token : null,
      );
      const connReady = deriveConnectionReady(status);
      setReady(status.ready);
      setConnectionReady(connReady);
      setUrl(status.url);
      setBundleSync(status.bundle_sync);
      await bridge.subscribeHostEvents(handleEvent);
      await syncUiAndBundles();
    } catch (err) {
      setError(asHostFailure(err));
      setReady(false);
      setConnectionReady(false);
      setDaemonPageOpen(true);
      setBundles([]);
      setBundlesLoaded(false);
      setUiModules([]);
    } finally {
      setBooting(false);
    }
  }, [bridge, handleEvent, syncUiAndBundles]);

  useEffect(() => {
    void boot();
  }, [boot]);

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
      await boot();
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
      setDaemonPageOpen(true);
      setBundleSync({ phase: 'error', message: failure.message });
      await refreshBundles();
    }
  }, [ready, boot, bridge, refreshBundles]);

  const reconnectDaemon = useCallback(async () => {
    if (!ready) {
      await boot();
      return;
    }
    try {
      await bridge.daemonReconnect?.();
    } catch {
      // retrySync below surfaces connection state
    }
    await retrySync();
  }, [ready, boot, bridge, retrySync]);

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
        setHasEnteredWorkspace(false);
        setDaemonStartAtDetail(false);
        rememberedRouteRef.current = null;
        setDaemonPageOpen(true);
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
    daemonStartAtDetail,
    hasEnteredWorkspace,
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
    setActiveNav,
    openDaemonPage,
    enterWorkspace,
    boot,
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
