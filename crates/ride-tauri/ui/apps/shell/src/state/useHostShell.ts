import { useCallback, useEffect, useRef, useState } from 'react';
import type {
  AgentView,
  BundleSyncState,
  BundleView,
  DaemonEntry,
  HostEventFrame,
  HostFailure,
  ModelView,
} from '@ride/sdk';
import type { ThemePreference } from '@ride/tokens';
import i18n, { resolveLocale, type LocalePreference } from '../i18n';
import { asHostFailure, getDefaultHostBridge, type HostBridge } from './hostBridge';

export type HostPhase = 'boot' | 'sync' | 'bootstrap' | 'ready';
export type NavDestination = 'chat' | 'workspace' | 'settings';

export interface HostShellState {
  phase: HostPhase;
  ready: boolean;
  engineReady: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  agents: AgentView[];
  models: ModelView[];
  bundleSync: BundleSyncState;
  error: HostFailure | null;
  theme: ThemePreference;
  locale: LocalePreference;
  sidebarExpanded: boolean;
  activeNav: NavDestination;
  daemonDialogOpen: boolean;
}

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
  const [agents, setAgents] = useState<AgentView[]>([]);
  const [models, setModels] = useState<ModelView[]>([]);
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
      case 'bundles':
        setBundles(frame.data ?? []);
        break;
      case 'bundle_sync':
        setBundleSync(frame.data);
        break;
      case 'engine_ready':
        setEngineReady(frame.data);
        break;
      case 'error':
        setError(frame.error);
        break;
      default:
        break;
    }
  }, []);

  const boot = useCallback(async () => {
    setError(null);
    setReady(false);
    try {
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
      setBundleSync(status.bundle_sync);
      await bridge.subscribeHostEvents(handleEvent);
      const list = await bridge.bundlesList().catch(() => []);
      setBundles(list);
    } catch (err) {
      setError(asHostFailure(err));
      setReady(false);
    }
  }, [bridge, handleEvent]);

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
        setBundleSync(status.bundle_sync);
        setError(null);
        await bridge.subscribeHostEvents(handleEvent);
        const list = await bridge.bundlesList().catch(() => []);
        setBundles(list);
        return null;
      } catch (err) {
        return asHostFailure(err);
      }
    },
    [bridge, handleEvent],
  );

  const forgetDaemon = useCallback(
    async (targetUrl: string) => {
      const next = await bridge.daemonForget(targetUrl);
      setDaemons(next);
    },
    [bridge],
  );

  const refreshBundles = useCallback(async () => {
    const list = await bridge.bundlesList();
    setBundles(list);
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
    agents,
    models,
    bundleSync,
    error,
    theme,
    locale,
    sidebarExpanded,
    activeNav,
    daemonDialogOpen,
    setActiveNav,
    setDaemonDialogOpen,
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
