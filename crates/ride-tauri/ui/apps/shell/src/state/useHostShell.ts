import { useCallback, useEffect, useRef, useState } from 'react';
import {
  detectPlatform,
  hostApi,
  isTauriEnvironment,
  setMediaStreamProxy,
  type AgentView,
  type BundleSyncState,
  type BundleView,
  type ConversationMove,
  type DaemonEntry,
  type HostEventFrame,
  type HostFailure,
  type LiveState,
  type ModelView,
  type SlashCommand,
  type SyncedUiModule,
} from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import i18n, { resolveLocale, type LocalePreference } from '../i18n';
import { asHostFailure, getDefaultHostBridge, type HostBridge } from './hostBridge';

export type NavDestination = 'chat' | 'workspace' | 'settings' | `mod:${string}`;

export interface ConversationTick {
  seq: number;
  step: ConversationMove;
}

export interface HostShellState {
  booting: boolean;
  ready: boolean;
  engineReady: boolean;
  daemonPageOpen: boolean;
  hasEnteredWorkspace: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  uiModules: SyncedUiModule[];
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
}

const EMPTY_LIVE_STATE: LiveState = {
  inbox: [],
  busy: false,
  state_label: null,
  started: false,
  row_count: 0,
};

export function useHostShell(customBridge?: HostBridge) {
  const bridgeRef = useRef<HostBridge>(customBridge ?? getDefaultHostBridge());
  const bridge = bridgeRef.current;

  const [booting, setBooting] = useState(true);
  const [ready, setReady] = useState(false);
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
  const [activeNav, setActiveNavState] = useState<NavDestination>('chat');

  const userOpenedDaemonRef = useRef(false);
  const settledWithoutEngineRef = useRef(false);
  const prevEngineReadyRef = useRef(false);

  const setActiveNav = useCallback((next: NavDestination) => {
    setActiveNavState(next);
  }, []);

  const openDaemonPage = useCallback(() => {
    userOpenedDaemonRef.current = true;
    setDaemonPageOpen(true);
  }, []);

  const enterWorkspace = useCallback(() => {
    if (!engineReady) return;
    userOpenedDaemonRef.current = false;
    setDaemonPageOpen(false);
    setHasEnteredWorkspace(true);
  }, [engineReady]);

  const handleEvent = useCallback((frame: HostEventFrame) => {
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
      case 'bundle_sync':
        setBundleSync(frame.data);
        if (
          frame.data.phase === 'error' ||
          (frame.data.phase === 'ready' && !frame.data.has_engine)
        ) {
          settledWithoutEngineRef.current = true;
        }
        break;
      case 'engine_ready':
        setEngineReady(frame.data);
        if (frame.data) {
          setError(null);
          if (!settledWithoutEngineRef.current && !userOpenedDaemonRef.current) {
            setDaemonPageOpen(false);
            setHasEnteredWorkspace(true);
          }
        } else {
          setDaemonPageOpen(true);
        }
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

  const syncInitialSession = useCallback(async () => {
    const [sel, live, uiMods] = await Promise.all([
      bridge.selected?.().catch(() => null) ?? Promise.resolve(null),
      bridge.liveState?.().catch(() => EMPTY_LIVE_STATE) ?? Promise.resolve(EMPTY_LIVE_STATE),
      bridge.uiModulesList?.().catch(() => []) ?? Promise.resolve([]),
    ]);
    if (sel !== undefined) setSelectedAgentId(sel);
    if (live) setLiveState(live);
    if (uiMods.length > 0) setUiModules(uiMods);
  }, [bridge]);

  useEffect(() => {
    if (ready && engineReady && !prevEngineReadyRef.current) {
      void syncInitialSession();
      void bridge.bundlesList().then(setBundles).catch(() => {});
    } else if (!engineReady && prevEngineReadyRef.current) {
      setAgents([]);
      setModels([]);
      setCommands([]);
      setSelectedAgentId(null);
      setLiveState(EMPTY_LIVE_STATE);
      setUiModules([]);
      setDaemonPageOpen(true);
    }
    prevEngineReadyRef.current = engineReady;
  }, [ready, engineReady, bridge, syncInitialSession]);

  const boot = useCallback(async () => {
    setBooting(true);
    setError(null);
    settledWithoutEngineRef.current = false;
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
      setReady(status.ready);
      setEngineReady(status.engine_ready);
      setUrl(status.url);
      setSelectedAgentId(status.selected);
      setBundleSync(status.bundle_sync);
      if (
        !status.engine_ready &&
        (status.bundle_sync.phase === 'error' ||
          (status.bundle_sync.phase === 'ready' && !status.bundle_sync.has_engine))
      ) {
        settledWithoutEngineRef.current = true;
      }
      if (status.engine_ready && !userOpenedDaemonRef.current) {
        setDaemonPageOpen(false);
        setHasEnteredWorkspace(true);
        setActiveNavState('chat');
      } else if (!status.engine_ready) {
        setDaemonPageOpen(true);
      }
      await bridge.subscribeHostEvents(handleEvent);
      const list = await bridge.bundlesList().catch(() => []);
      setBundles(list);
      await syncInitialSession();
    } catch (err) {
      settledWithoutEngineRef.current = true;
      setError(asHostFailure(err));
      setReady(false);
      setEngineReady(false);
      setDaemonPageOpen(true);
      setBundles([]);
      setUiModules([]);
    } finally {
      setBooting(false);
    }
  }, [bridge, handleEvent, syncInitialSession]);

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
    const [list, mods] = await Promise.all([
      bridge.bundlesList().catch(() => null),
      bridge.uiModulesList?.().catch(() => null) ?? Promise.resolve(null),
    ]);
    if (list) setBundles(list);
    if (mods) setUiModules(mods);
  }, [bridge, ready]);

  const retrySync = useCallback(async () => {
    if (!ready) {
      await boot();
      return;
    }
    setError(null);
    try {
      const hasEngine = await bridge.syncBundles();
      setEngineReady(hasEngine);
      if (!hasEngine) {
        setDaemonPageOpen(true);
      }
      await refreshBundles();
    } catch (err) {
      const failure = asHostFailure(err);
      setEngineReady(false);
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
        setDaemons(prefs.daemons);
        setRemoteUrl(prefs.current);
        setReady(status.ready);
        setEngineReady(status.engine_ready);
        setUrl(status.url);
        setSelectedAgentId(status.selected);
        setBundleSync(status.bundle_sync);
        setError(null);
        settledWithoutEngineRef.current = !status.engine_ready;
        if (status.engine_ready) {
          userOpenedDaemonRef.current = false;
          setDaemonPageOpen(false);
          setHasEnteredWorkspace(true);
        } else {
          setDaemonPageOpen(true);
        }
        await bridge.subscribeHostEvents(handleEvent);
        const list = await bridge.bundlesList().catch(() => []);
        setBundles(list);
        await syncInitialSession();
        return null;
      } catch (err) {
        return asHostFailure(err);
      }
    },
    [bridge, handleEvent, syncInitialSession],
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
    engineReady,
    daemonPageOpen,
    hasEnteredWorkspace,
    url,
    remoteUrl,
    daemons,
    bundles,
    uiModules,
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
    setActiveNav,
    openDaemonPage,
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
