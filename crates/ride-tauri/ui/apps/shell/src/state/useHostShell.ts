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

export type HostPhase = 'boot' | 'sync' | 'bootstrap' | 'ready';
export type NavDestination = 'chat' | 'workspace' | 'settings' | `mod:${string}`;

export interface ConversationTick {
  seq: number;
  step: ConversationMove;
}

export interface HostShellState {
  phase: HostPhase;
  ready: boolean;
  engineReady: boolean;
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
  daemonDialogOpen: boolean;
}

const EMPTY_LIVE_STATE: LiveState = {
  inbox: [],
  busy: false,
  state_label: null,
  started: false,
  row_count: 0,
};

export function derivePhase(
  ready: boolean,
  engineReady: boolean,
  bundleSync: BundleSyncState,
): HostPhase {
  if (!ready) return 'boot';
  if (engineReady) return 'ready';
  if (
    bundleSync.phase === 'connecting' ||
    bundleSync.phase === 'fetching_manifest' ||
    bundleSync.phase === 'downloading' ||
    bundleSync.phase === 'mounting' ||
    bundleSync.phase === 'error'
  ) {
    return 'sync';
  }
  return 'bootstrap';
}

export function useHostShell(customBridge?: HostBridge) {
  const bridgeRef = useRef<HostBridge>(customBridge ?? getDefaultHostBridge());
  const bridge = bridgeRef.current;

  const [ready, setReady] = useState(false);
  const [engineReady, setEngineReady] = useState(false);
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
  const [activeNav, setActiveNav] = useState<NavDestination>('chat');
  const [daemonDialogOpen, setDaemonDialogOpen] = useState(false);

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

  const boot = useCallback(async () => {
    setError(null);
    setReady(false);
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
      await bridge.subscribeHostEvents(handleEvent);
      const list = await bridge.bundlesList().catch(() => []);
      setBundles(list);
      await syncInitialSession();
    } catch (err) {
      setError(asHostFailure(err));
      setReady(false);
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

  const refreshBundles = useCallback(async () => {
    const [list, mods] = await Promise.all([
      bridge.bundlesList(),
      bridge.uiModulesList?.().catch(() => []) ?? Promise.resolve([]),
    ]);
    setBundles(list);
    setUiModules(mods);
  }, [bridge]);

  const phase = derivePhase(ready, engineReady, bundleSync);

  return {
    bridge,
    phase,
    ready,
    engineReady,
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
    daemonDialogOpen,
    setActiveNav,
    setDaemonDialogOpen,
    setSelectedAgentId,
    selectAgent,
    boot,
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
