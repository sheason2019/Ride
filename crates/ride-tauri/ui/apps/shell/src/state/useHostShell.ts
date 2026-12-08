import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  detectPlatform,
  hostApi,
  isTauriEnvironment,
  setMediaStreamProxy,
  type BundleSyncState,
  type BundleView,
  type DaemonEntry,
  type HostFailure,
  type SyncedUiModule,
} from '@ride/sdk';
import type {
  AgentView,
  ConversationMove,
  LegacyBootStatus,
  LegacyHostEventFrame,
  LiveState,
  ModelView,
  SlashCommand,
} from './legacyTypes';
import type { ThemePreference } from '@ride/tokens';
import i18n, { resolveLocale, type LocalePreference } from '../i18n';
import { asHostFailure, getDefaultHostBridge, type HostBridge } from './hostBridge';
import {
  collectSortedModuleRoutes,
  electDefaultRoute,
  findActiveModuleRoute,
  isLegacyRideStdActive,
  type NavDestination,
  type ResolvedModuleRoute,
} from './moduleRoutes';

export type { NavDestination, ResolvedModuleRoute } from './moduleRoutes';

export interface ConversationTick {
  seq: number;
  step: ConversationMove;
}

export interface HostShellState {
  booting: boolean;
  ready: boolean;
  connectionReady: boolean;
  engineReady: boolean;
  legacyBridgeActive: boolean;
  daemonPageOpen: boolean;
  hasEnteredWorkspace: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  uiModules: SyncedUiModule[];
  sidebarRoutes: ResolvedModuleRoute[];
  settingsRoutes: ResolvedModuleRoute[];
  agents: AgentView[];
  models: ModelView[];
  commands: SlashCommand[];
  selectedAgentId: string | null;
  liveState: LiveState;
  conversationTick: ConversationTick;
  bundleSync: BundleSyncState;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  sidebarExpanded: boolean;
  activeNav: NavDestination;
  defaultNav: NavDestination;
}

const EMPTY_LIVE_STATE: LiveState = {
  inbox: [],
  busy: false,
  state_label: null,
  started: false,
  row_count: 0,
};

function deriveConnectionReady(status: LegacyBootStatus): boolean {
  if (typeof status.connection_ready === 'boolean') {
    return status.connection_ready;
  }
  return status.ready && (Boolean(status.engine_ready) || status.bundle_sync.phase === 'ready');
}

export function useHostShell(customBridge?: HostBridge) {
  const bridgeRef = useRef<HostBridge>(customBridge ?? getDefaultHostBridge());
  const bridge = bridgeRef.current;

  const [booting, setBooting] = useState(true);
  const [ready, setReady] = useState(false);
  const [connectionReady, setConnectionReady] = useState(false);
  const [engineReady, setEngineReady] = useState(false);
  const [daemonPageOpen, setDaemonPageOpen] = useState(true);
  const [hasEnteredWorkspace, setHasEnteredWorkspace] = useState(false);
  const [url, setUrl] = useState('');
  const [remoteUrl, setRemoteUrl] = useState('');
  const [daemons, setDaemons] = useState<DaemonEntry[]>([]);
  const [bundles, setBundles] = useState<BundleView[]>([]);
  const [uiModules, setUiModules] = useState<SyncedUiModule[]>([]);
  const [agents, setAgents] = useState<AgentView[]>([]);
  const [models, setModels] = useState<ModelView[]>([]);
  const [commands, setCommands] = useState<SlashCommand[]>([]);
  const [selectedAgentId, setSelectedAgentId] = useState<string | null>(null);
  const [liveState, setLiveState] = useState<LiveState>(EMPTY_LIVE_STATE);
  const [conversationTick, setConversationTick] = useState<ConversationTick>({
    seq: 0,
    step: { kind: 'whole' },
  });
  const [bundleSync, setBundleSync] = useState<BundleSyncState>({ phase: 'connecting' });
  const [error, setError] = useState<HostFailure | null>(null);
  const [theme, setThemeState] = useState<ThemePreference>('system');
  const [locale, setLocaleState] = useState<LocalePreference>('system');
  const [sidebarExpanded, setSidebarExpanded] = useState(true);
  const [activeNav, setActiveNavState] = useState<NavDestination>('empty');

  const userOpenedDaemonRef = useRef(false);
  const rememberedRouteRef = useRef<NavDestination | null>(null);
  const prevEngineReadyRef = useRef(false);
  const prevConnectionReadyRef = useRef(false);

  const sidebarRoutes = useMemo(
    () => collectSortedModuleRoutes(uiModules, 'sidebar'),
    [uiModules],
  );
  const settingsRoutes = useMemo(
    () => collectSortedModuleRoutes(uiModules, 'settings_tab'),
    [uiModules],
  );
  const legacyBridgeActive = useMemo(
    () => isLegacyRideStdActive(engineReady, uiModules),
    [engineReady, uiModules],
  );
  const defaultNav = useMemo(
    () =>
      electDefaultRoute({
        sidebarRoutes,
        rememberedRoute: rememberedRouteRef.current,
        legacyBridgeActive,
      }),
    [sidebarRoutes, legacyBridgeActive],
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
      if (current === 'chat' || current === 'workspace') {
        if (legacyBridgeActive) return current;
        return electDefaultRoute({
          sidebarRoutes,
          rememberedRoute: rememberedRouteRef.current,
          legacyBridgeActive,
        });
      }
      if (current.startsWith('mod:')) {
        const stillEnabled = findActiveModuleRoute(current, sidebarRoutes);
        if (stillEnabled) return stillEnabled.key;
        return electDefaultRoute({
          sidebarRoutes,
          rememberedRoute: null,
          legacyBridgeActive,
        });
      }
      return electDefaultRoute({
        sidebarRoutes,
        rememberedRoute: rememberedRouteRef.current,
        legacyBridgeActive,
      });
    });
  }, [sidebarRoutes, legacyBridgeActive]);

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

  const handleEvent = useCallback((frame: LegacyHostEventFrame) => {
    switch (frame.type) {
      case 'agents':
        setAgents(frame.data ?? []);
        break;
      case 'models':
        setModels(frame.data ?? []);
        break;
      case 'commands':
        setCommands(frame.data ?? []);
        break;
      case 'bundles':
        setBundles(frame.data ?? []);
        break;
      case 'ui_modules':
        setUiModules(frame.data ?? []);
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
        } else if (frame.data.phase === 'error') {
          setConnectionReady(false);
        }
        break;
      case 'engine_ready':
        setEngineReady(frame.data);
        break;
      case 'conversation_step':
        setLiveState(frame.live);
        setConversationTick((prev) => ({ seq: prev.seq + 1, step: frame.step }));
        break;
      case 'error':
        setError(frame.error);
        break;
      default:
        break;
    }
  }, []);

  const syncUiAndBundles = useCallback(async () => {
    const [list, uiMods] = await Promise.all([
      bridge.bundlesList().catch(() => null),
      bridge.uiModulesList?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    if (list) setBundles(list);
    if (uiMods) setUiModules(uiMods);
  }, [bridge]);

  const syncLegacySession = useCallback(async () => {
    const [sel, live] = await Promise.all([
      bridge.selected?.().catch(() => null) ?? Promise.resolve(null),
      bridge.liveState?.().catch(() => EMPTY_LIVE_STATE) ?? Promise.resolve(EMPTY_LIVE_STATE),
    ]);
    if (sel !== undefined) setSelectedAgentId(sel);
    if (live) setLiveState(live);
  }, [bridge]);

  useEffect(() => {
    if (ready && connectionReady && !prevConnectionReadyRef.current) {
      void syncUiAndBundles();
    } else if (!connectionReady && prevConnectionReadyRef.current) {
      setDaemonPageOpen(true);
    }
    prevConnectionReadyRef.current = connectionReady;
  }, [ready, connectionReady, syncUiAndBundles]);

  useEffect(() => {
    if (ready && engineReady && !prevEngineReadyRef.current) {
      void syncLegacySession();
      void syncUiAndBundles();
    } else if (!engineReady && prevEngineReadyRef.current) {
      setAgents([]);
      setModels([]);
      setCommands([]);
      setSelectedAgentId(null);
      setLiveState(EMPTY_LIVE_STATE);
    }
    prevEngineReadyRef.current = engineReady;
  }, [ready, engineReady, syncLegacySession, syncUiAndBundles]);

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
      setEngineReady(Boolean(status.engine_ready));
      setUrl(status.url);
      setSelectedAgentId(status.selected ?? null);
      setBundleSync(status.bundle_sync);
      if (connReady && !userOpenedDaemonRef.current) {
        setDaemonPageOpen(false);
        setHasEnteredWorkspace(true);
      } else if (!connReady) {
        setDaemonPageOpen(true);
      }
      await bridge.subscribeHostEvents(handleEvent);
      await syncUiAndBundles();
      if (status.engine_ready) {
        await syncLegacySession();
      }
    } catch (err) {
      setError(asHostFailure(err));
      setReady(false);
      setConnectionReady(false);
      setEngineReady(false);
      setDaemonPageOpen(true);
      setBundles([]);
      setUiModules([]);
    } finally {
      setBooting(false);
    }
  }, [bridge, handleEvent, syncLegacySession, syncUiAndBundles]);

  useEffect(() => {
    void boot();
  }, [boot]);

  const selectAgent = useCallback(
    async (agentId: string | null) => {
      if (agentId === null) {
        await bridge.unselect?.();
        setSelectedAgentId(null);
        setLiveState(EMPTY_LIVE_STATE);
        setConversationTick((prev) => ({ seq: prev.seq + 1, step: { kind: 'whole' } }));
        return;
      }
      await bridge.select?.(agentId);
      setSelectedAgentId(agentId);
      const live = await bridge.liveState?.().catch(() => EMPTY_LIVE_STATE);
      if (live) setLiveState(live);
      setConversationTick((prev) => ({ seq: prev.seq + 1, step: { kind: 'whole' } }));
    },
    [bridge],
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
      const hasEngine = await bridge.syncBundles();
      setEngineReady(hasEngine);
      setConnectionReady(true);
      setBundleSync((prev) =>
        prev.phase === 'ready'
          ? prev
          : { phase: 'ready', has_engine: hasEngine, module_count: bundles.length },
      );
      await refreshBundles();
    } catch (err) {
      const failure = asHostFailure(err);
      setConnectionReady(false);
      setEngineReady(false);
      setDaemonPageOpen(true);
      setBundleSync({ phase: 'error', message: failure.message });
      await refreshBundles();
    }
  }, [ready, boot, bridge, bundles.length, refreshBundles]);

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
        setEngineReady(Boolean(status.engine_ready));
        setUrl(status.url);
        setSelectedAgentId(status.selected ?? null);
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
        if (status.engine_ready) {
          await syncLegacySession();
        }
        return null;
      } catch (err) {
        return asHostFailure(err);
      }
    },
    [bridge, handleEvent, syncLegacySession, syncUiAndBundles],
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
    engineReady,
    legacyBridgeActive,
    daemonPageOpen,
    hasEnteredWorkspace,
    url,
    remoteUrl,
    daemons,
    bundles,
    uiModules,
    sidebarRoutes,
    settingsRoutes,
    agents,
    models,
    commands,
    selectedAgentId,
    liveState,
    conversationTick,
    bundleSync,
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
    setSelectedAgentId,
    selectAgent,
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
    setEngineReady,
  };
}
