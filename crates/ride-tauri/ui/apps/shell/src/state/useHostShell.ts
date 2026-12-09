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
  daemonPageOpen: boolean;
  hasEnteredWorkspace: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  bundleCatalog: BundleCatalogConfig;
  uiModules: SyncedUiModule[];
  sidebarRoutes: ResolvedModuleRoute[];
  settingsRoutes: ResolvedModuleRoute[];
  bundleSync: BundleSyncState;
  lastModulesUpdate: (BundleModulesUpdatedEvent & { seq: number }) | null;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  sidebarExpanded: boolean;
  activeNav: NavDestination;
  defaultNav: NavDestination;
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
  const [hasEnteredWorkspace, setHasEnteredWorkspace] = useState(false);
  const [url, setUrl] = useState('');
  const [remoteUrl, setRemoteUrl] = useState('');
  const [daemons, setDaemons] = useState<DaemonEntry[]>([]);
  const [bundles, setBundles] = useState<BundleView[]>([]);
  const [bundleCatalog, setBundleCatalog] = useState<BundleCatalogConfig>({
    aliases: {},
    catalog: [],
  });
  const [uiModules, setUiModules] = useState<SyncedUiModule[]>([]);
  const [bundleSync, setBundleSync] = useState<BundleSyncState>({ phase: 'connecting' });
  const [lastModulesUpdate, setLastModulesUpdate] = useState<
    (BundleModulesUpdatedEvent & { seq: number }) | null
  >(null);
  const [error, setError] = useState<HostFailure | null>(null);
  const [theme, setThemeState] = useState<ThemePreference>(() => readInitialThemePreference());
  const [locale, setLocaleState] = useState<LocalePreference>('system');
  const [sidebarExpanded, setSidebarExpanded] = useState(true);
  const [activeNav, setActiveNavState] = useState<NavDestination>('empty');

  const userOpenedDaemonRef = useRef(false);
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
  const defaultNav = useMemo(
    () =>
      electDefaultRoute({
        sidebarRoutes,
        rememberedRoute: rememberedRouteRef.current,
      }),
    [sidebarRoutes],
  );

  const setActiveNav = useCallback((next: NavDestination) => {
    if (next !== 'settings' && next !== 'empty') {
      rememberedRouteRef.current = next;
    }
    setActiveNavState(next);
  }, []);

  useEffect(() => {
    setActiveNavState((current) => {
      if (current === 'settings') return current;
      if (current.startsWith('mod:')) {
        const stillEnabled = findActiveModuleRoute(current, sidebarRoutes);
        if (stillEnabled) return stillEnabled.key;
        return electDefaultRoute({
          sidebarRoutes,
          rememberedRoute: null,
        });
      }
      return electDefaultRoute({
        sidebarRoutes,
        rememberedRoute: rememberedRouteRef.current,
      });
    });
  }, [sidebarRoutes]);

  const openDaemonPage = useCallback(() => {
    userOpenedDaemonRef.current = true;
    setDaemonPageOpen(true);
  }, []);

  const markDaemonInteracted = useCallback(() => {
    userOpenedDaemonRef.current = true;
  }, []);

  const enterWorkspace = useCallback(() => {
    if (!connectionReady) return;
    userOpenedDaemonRef.current = false;
    setDaemonPageOpen(false);
    setHasEnteredWorkspace(true);
  }, [connectionReady]);

  const handleEvent = useCallback((frame: HostEventFrame) => {
    switch (frame.type) {
      case 'bundles':
        setBundles(frame.data ?? []);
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
          if (!userOpenedDaemonRef.current) {
            setDaemonPageOpen(false);
            setHasEnteredWorkspace(true);
          }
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
          if (!userOpenedDaemonRef.current) {
            setDaemonPageOpen(false);
            setHasEnteredWorkspace(true);
          }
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
    if (list) setBundles(list);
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

  const boot = useCallback(
    async (opts?: { preserveDaemonPage?: boolean }) => {
      if (opts?.preserveDaemonPage) {
        userOpenedDaemonRef.current = true;
      }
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
        setSidebarExpanded(prefs.sidebar !== 'hidden');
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
        if (connReady && !userOpenedDaemonRef.current) {
          setDaemonPageOpen(false);
          setHasEnteredWorkspace(true);
        } else if (!connReady) {
          setDaemonPageOpen(true);
        }
        await bridge.subscribeHostEvents(handleEvent);
        await syncUiAndBundles();
      } catch (err) {
        setError(asHostFailure(err));
        setReady(false);
        setConnectionReady(false);
        setDaemonPageOpen(true);
        setBundles([]);
        setUiModules([]);
      } finally {
        setBooting(false);
      }
    },
    [bridge, handleEvent, syncUiAndBundles],
  );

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

  const toggleSidebar = useCallback(async () => {
    setSidebarExpanded((prev) => {
      const next = !prev;
      void bridge.prefsSave('sidebar', next ? 'shown' : 'hidden');
      return next;
    });
  }, [bridge]);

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
        setHasEnteredWorkspace(false);
        rememberedRouteRef.current = null;
        userOpenedDaemonRef.current = true;
        if (!connReady) {
          setDaemonPageOpen(true);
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
    daemonPageOpen,
    hasEnteredWorkspace,
    url,
    remoteUrl,
    daemons,
    bundles,
    bundleCatalog,
    uiModules,
    sidebarRoutes,
    settingsRoutes,
    bundleSync,
    lastModulesUpdate,
    error,
    theme,
    locale,
    sidebarExpanded,
    activeNav,
    defaultNav,
    setActiveNav,
    openDaemonPage,
    markDaemonInteracted,
    enterWorkspace,
    boot,
    retrySync,
    reconnectDaemon,
    setTheme,
    setLocale,
    toggleSidebar,
    switchDaemon,
    forgetDaemon,
    refreshBundles,
    setBundleSync,
  };
}
