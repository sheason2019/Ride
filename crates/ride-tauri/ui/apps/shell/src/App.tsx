import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { HashRouter, useLocation, useNavigate } from 'react-router';
import { AnimatePresence, LazyMotion, MotionConfig, useIsPresent } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  ToastProvider,
  TooltipProvider,
  VIEW_SWITCH_TRANSITION,
  useToast,
} from '@ride/ui';

const loadMotionFeatures = () => import('./lib/motionFeatures').then((mod) => mod.default);
import {
  detectPlatform,
  installNativeContextMenuGuard,
  normalizeGuestSubPath,
  type NavigationRouteItem,
  type NavigationStateSnapshot,
  type PreferencesSnapshot,
  type RideModuleContext,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { ViewLayer } from './components/ViewLayer';
import { DesktopWindowChromeOverlay } from './layout/DesktopWindowChrome';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { L2SandboxHost } from './microfrontends/L2SandboxHost';
import {
  SandboxPoolContext,
  SandboxPoolManager,
  type L2HostAdapter,
} from './microfrontends/SandboxPoolManager';
import { DaemonScreen } from './screens/DaemonScreen';
import { NotFoundScreen } from './screens/NotFoundScreen';
import type { HostBridge } from './state/hostBridge';
import {
  makeAppPathFromNav,
  makeModuleAppPath,
  normalizeRoutePath,
  resolveAppRouteTarget,
  resolveModuleByTarget,
  safeDecodeUriComponent,
} from './state/moduleRoutes';
import { installRideBackHandler, useBackHandler } from './state/backStack';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { hasPendingApprovals } from './modules/settings/useBundleManager';
import { useTheme } from './state/useTheme';
import { useViewportInsets } from './state/useViewportInsets';

function TierLayer({ children }: { children: ReactNode }) {
  const isPresent = useIsPresent();
  return (
    <m.div
      initial={VIEW_SWITCH_TRANSITION.initial}
      animate={{
        ...VIEW_SWITCH_TRANSITION.animate,
        transition: VIEW_SWITCH_TRANSITION.enter,
      }}
      exit={{
        ...VIEW_SWITCH_TRANSITION.exit,
        transition: VIEW_SWITCH_TRANSITION.exitTransition,
      }}
      aria-hidden={!isPresent || undefined}
      inert={!isPresent || undefined}
      style={isPresent ? undefined : { pointerEvents: 'none' }}
      className="absolute inset-0 flex flex-col overflow-hidden"
    >
      {children}
    </m.div>
  );
}

function ShellInner({ bridge }: { bridge?: HostBridge }) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();
  const shell = useHostShell(bridge);
  const location = useLocation();
  const navigate = useNavigate();
  const breakpoint = useBreakpoint();
  const themeState = useTheme(shell.theme);
  useViewportInsets();
  const [moduleRouteParams, setModuleRouteParams] = useState<
    Record<string, { path: string; params: Record<string, unknown> }>
  >({});
  const [windowChromeTopPx, setWindowChromeTopPx] = useState(0);
  const handleWindowChromeTopChange = useCallback((windowPx: number) => {
    setWindowChromeTopPx((prev) => (prev === windowPx ? prev : windowPx));
  }, []);

  const activeModuleView = useMemo(() => {
    if (!shell.connectionReady) return null;
    const loc = shell.workspaceLoc;
    if (!loc) return null;
    const mod = shell.uiModules.find((m) => m.id === loc.moduleId);
    if (!mod) return null;
    const override = moduleRouteParams[mod.id];
    const matchesRoute =
      override &&
      (override.path === loc.pathOnly ||
        override.path.startsWith(loc.pathOnly === '/' ? '/' : `${loc.pathOnly}/`));
    return {
      mod,
      subPath: loc.subPath,
      routeParams: matchesRoute ? override.params : {},
    };
  }, [shell.connectionReady, shell.workspaceLoc, shell.uiModules, moduleRouteParams]);

  const viewKind = useMemo<'daemon' | 'workspace' | 'not-found'>(() => {
    const p = location.pathname;
    if (p === '/' || p === '/daemon' || p === '/daemon/detail') {
      return 'daemon';
    }
    if (p.startsWith('/daemon/modules/')) {
      const rawId = p.slice('/daemon/modules/'.length);
      if (!rawId || rawId.includes('/')) return 'not-found';
      const modId = safeDecodeUriComponent(rawId);
      return shell.bundles.some((b) => b.id === modId) ? 'daemon' : 'not-found';
    }
    if (shell.workspaceLoc) {
      return activeModuleView ? 'workspace' : 'not-found';
    }
    return 'not-found';
  }, [location.pathname, shell.bundles, shell.workspaceLoc, activeModuleView]);

  const pendingBundleCount = useMemo(
    () => shell.bundles.filter((b) => hasPendingApprovals(b)).length,
    [shell.bundles],
  );

  // A module package an agent published with dangerous permissions lands pending:
  // toast once when it first appears (or its pending set changes), with a
  // button straight to the approval list. The first loaded listing is the
  // baseline — modules pending since before this shell loaded must not
  // announce themselves as news, while a listing that loads empty still
  // baselines (so the first runtime publish on an empty daemon toasts).
  // A daemon switch re-baselines on its first loaded listing.
  const seenPendingBundlesRef = useRef<Map<string, string> | null>(null);
  const seenPendingDaemonRef = useRef(shell.url);
  useEffect(() => {
    if (seenPendingDaemonRef.current !== shell.url) {
      seenPendingDaemonRef.current = shell.url;
      seenPendingBundlesRef.current = null;
    }
    if (!shell.bundlesLoaded) return;
    const pending = shell.bundles.filter((b) => hasPendingApprovals(b));
    const signature = (b: (typeof pending)[number]) =>
      `${b.version}:${(b.pending_permissions ?? []).join(',')}`;
    let seen = seenPendingBundlesRef.current;
    if (seen === null) {
      seen = new Map(pending.map((b) => [b.id, signature(b)]));
      seenPendingBundlesRef.current = seen;
      return;
    }
    for (const bundle of pending) {
      const sig = signature(bundle);
      if (seen.get(bundle.id) !== sig) {
        seen.set(bundle.id, sig);
        showToast(t('bundlePendingApprovalNotice', { name: bundle.id }), 'warning', {
          label: t('bundleReviewAction'),
          onClick: () => shell.openDaemonPage(true),
        });
      }
    }
    for (const id of [...seen.keys()]) {
      if (!pending.some((b) => b.id === id)) seen.delete(id);
    }
  }, [shell, shell.bundles, shell.bundlesLoaded, shell.url, showToast, t]);

  const handleGlobalShortcut = useCallback(
    (e: Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey'>): boolean => {
      if (viewKind !== 'workspace') return false;
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return false;
      if (e.key === ',') {
        if (shell.settingsRoutes.length > 0) {
          shell.setActiveNav(shell.settingsRoutes[0].key);
        } else {
          shell.openDaemonPage(true);
        }
        return true;
      }
      return false;
    },
    [viewKind, shell],
  );

  useEffect(() => {
    if (viewKind !== 'workspace') {
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (handleGlobalShortcut(e)) {
        e.preventDefault();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [viewKind, handleGlobalShortcut]);

  useEffect(() => installRideBackHandler(), []);
  useEffect(() => installNativeContextMenuGuard(), []);

  // Bottom of the back stack: unwind workspace nav to its default route, then
  // back to the daemon page. At DaemonScreen or NotFoundScreen this yields to
  // their own registered handlers.
  useBackHandler(() => {
    if (viewKind !== 'workspace') {
      return false;
    }
    const allNavRoutes = [...shell.sidebarRoutes, ...shell.settingsRoutes];
    const defaultAppPath = shell.defaultNav
      ? makeAppPathFromNav(shell.defaultNav, allNavRoutes)
      : null;
    const currentAppPath = `${location.pathname}${location.search}`;
    if (
      shell.defaultNav &&
      (shell.activeNav !== shell.defaultNav ||
        (defaultAppPath !== null && currentAppPath !== defaultAppPath))
    ) {
      if (defaultAppPath) {
        navigate(defaultAppPath);
      } else {
        shell.setActiveNav(shell.defaultNav);
      }
      return true;
    }
    shell.openDaemonPage();
    return true;
  });

  const themeSnapshot: RideThemeSnapshot = useMemo(
    () => ({
      mode: themeState.resolved,
      nativeVibrancy: themeState.nativeVibrancy,
      glassTier: themeState.glassTier,
    }),
    [themeState.resolved, themeState.nativeVibrancy, themeState.glassTier],
  );

  const moduleContext: RideModuleContext = useMemo(
    () => ({
      daemonConnected: shell.connectionReady,
      moduleIdentity: { id: '' },
      routePath: '/',
      routeParams: {},
      theme: themeState.resolved,
      locale: i18n.language,
      nativeVibrancy: themeState.nativeVibrancy,
      glassTier: themeState.glassTier,
    }),
    [
      shell.connectionReady,
      themeState.resolved,
      i18n.language,
      themeState.nativeVibrancy,
      themeState.glassTier,
    ],
  );

  const daemonLabel = shell.remoteUrl || t('daemonLocal');

  const navigationState: NavigationStateSnapshot = useMemo(() => {
    const mapRoute = (
      r: (typeof shell.sidebarRoutes)[number],
      placement: 'sidebar' | 'settings_tab',
    ): NavigationRouteItem => ({
      key: r.key,
      appPath: makeModuleAppPath(r.id, r.path),
      moduleId: r.id,
      path: r.path,
      title: r.title,
      titleI18n: r.titleI18n ?? undefined,
      placement,
      icon: r.icon,
      order: r.order,
      isDefault: r.isDefault,
    });
    return {
      routes: [
        ...shell.sidebarRoutes.map((r) => mapRoute(r, 'sidebar')),
        ...shell.settingsRoutes.map((r) => mapRoute(r, 'settings_tab')),
      ],
      activeAppPath: `${location.pathname}${location.search}`,
      activeNavKey: shell.activeNav,
      daemonLabel,
      daemonReady: shell.ready,
      connectionReady: shell.connectionReady,
      pendingBundleCount,
    };
  }, [
    shell.sidebarRoutes,
    shell.settingsRoutes,
    shell.activeNav,
    shell.ready,
    shell.connectionReady,
    location.pathname,
    location.search,
    daemonLabel,
    pendingBundleCount,
  ]);

  const preferencesSnapshot: PreferencesSnapshot = useMemo(
    () => ({
      theme: shell.theme,
      locale: shell.locale,
    }),
    [shell.theme, shell.locale],
  );

  const platform = detectPlatform();
  const isMobile = platform === 'ios' || platform === 'android';
  // Mobile retains all three Tier-2 guests so page transitions cross-fade
  // between warm slots instead of reloading the incoming iframe.
  const maxPool = isMobile ? 3 : breakpoint === 'compact' ? 2 : 5;

  const poolManagerRef = useRef<SandboxPoolManager | null>(null);
  if (!poolManagerRef.current) {
    poolManagerRef.current = new SandboxPoolManager(maxPool, {
      themeSnapshot,
      locale: i18n.language,
      baseContext: moduleContext,
      platform,
      windowChromeTop: windowChromeTopPx,
      navigationState,
      preferences: preferencesSnapshot,
    });
  }
  const poolManager = poolManagerRef.current;

  useEffect(() => {
    poolManager.setMaxSize(maxPool);
  }, [poolManager, maxPool]);

  useEffect(() => {
    poolManager.syncEnvironment({
      themeSnapshot,
      locale: i18n.language,
      baseContext: moduleContext,
      platform,
      windowChromeTop: windowChromeTopPx,
      navigationState,
      preferences: preferencesSnapshot,
    });
  }, [
    poolManager,
    themeSnapshot,
    i18n.language,
    moduleContext,
    platform,
    windowChromeTopPx,
    navigationState,
    preferencesSnapshot,
  ]);

  useEffect(() => {
    poolManager.reconcileModules(shell.uiModules);
  }, [poolManager, shell.uiModules]);

  const lastToastedSeqRef = useRef(0);
  useEffect(() => {
    const update = shell.lastModulesUpdate;
    if (!update || update.seq <= lastToastedSeqRef.current) return;
    lastToastedSeqRef.current = update.seq;
    if (update.reason !== 'hot_reload') return;
    if (update.warning) {
      showToast(t('bundleHotReloadWarning', { message: update.warning }), 'warning');
      return;
    }
    for (const modId of update.changed_bundles) {
      const mod = update.ui_modules.find((m) => m.id === modId);
      if (mod) {
        showToast(
          t('bundleHotReloadedNotice', { name: modId, version: mod.version }),
          'info',
        );
      } else {
        showToast(t('bundleDisabledNotice', { name: modId }), 'info');
      }
    }
  }, [shell.lastModulesUpdate, showToast, t]);

  const prevDaemonUrlRef = useRef(shell.url);
  useEffect(() => {
    if (prevDaemonUrlRef.current !== shell.url) {
      prevDaemonUrlRef.current = shell.url;
      poolManager.resetForDaemonSwitch();
      setModuleRouteParams({});
    }
  }, [poolManager, shell.url]);

  useEffect(() => {
    if (!shell.connectionReady) {
      poolManager.resetForDaemonSwitch();
    }
  }, [poolManager, shell.connectionReady]);

  useEffect(() => {
    return () => {
      poolManager.dispose();
    };
  }, [poolManager]);

  const navigateModule = useCallback(
    async (
      target: string,
      path = '/',
      params: Record<string, unknown> = {},
    ) => {
      const cleanSubPath = normalizeGuestSubPath(path);
      const qIdx = cleanSubPath.indexOf('?');
      const cleanPathOnly = normalizeRoutePath(qIdx < 0 ? cleanSubPath : cleanSubPath.slice(0, qIdx));
      const resolvedMod = resolveModuleByTarget(target, shell.uiModules);
      const canonicalId = resolvedMod?.id ?? target;
      setModuleRouteParams((prev) => ({
        ...prev,
        [canonicalId]: { path: cleanPathOnly, params },
      }));
      const targetAppPath = makeModuleAppPath(canonicalId, cleanSubPath);
      const resolved = resolveAppRouteTarget(
        targetAppPath,
        shell.sidebarRoutes,
        shell.settingsRoutes,
        shell.defaultNav,
      );
      if (resolved?.kind === 'nav') {
        navigate(resolved.appPath);
        return;
      }
      if (resolved?.kind === 'daemon') {
        shell.openDaemonPage(Boolean(resolved.openDetail), resolved.moduleId);
        return;
      }
      if (resolvedMod) {
        navigate(targetAppPath);
      }
    },
    [shell, navigate],
  );

  const hostAdapter: L2HostAdapter = useMemo(
    () => ({
      moduleExtHttp: shell.bridge.moduleExtHttp,
      moduleRpc: shell.bridge.moduleRpc,
      moduleStreamSubscribe: shell.bridge.moduleStreamSubscribe,
      moduleStreamUnsubscribe: shell.bridge.moduleStreamUnsubscribe,
      mediaStreamInfo: shell.bridge.mediaStreamInfo,
      onPushSubPath: (moduleId, nextSubPath, pushOpts) => {
        navigate(makeModuleAppPath(moduleId, nextSubPath), {
          replace: Boolean(pushOpts?.replace),
        });
      },
      navigateApp: async (targetRoute) => {
        const resolved = resolveAppRouteTarget(
          targetRoute,
          shell.sidebarRoutes,
          shell.settingsRoutes,
          shell.defaultNav,
        );
        if (!resolved) {
          navigate(normalizeRoutePath(targetRoute));
          return;
        }
        if (resolved.kind === 'daemon') {
          shell.openDaemonPage(Boolean(resolved.openDetail), resolved.moduleId);
          return;
        }
        navigate(resolved.appPath);
      },
      navigateModule,
      goBack: async () => {
        const allRoutes = [...shell.sidebarRoutes, ...shell.settingsRoutes];
        const defaultRoute = shell.defaultNav
          ? (allRoutes.find((r) => r.key === shell.defaultNav) ?? null)
          : null;
        const warmDefaultSlot = defaultRoute
          ? poolManager.getSlots().find((s) => s.mod.id === defaultRoute.id)
          : undefined;
        const appPath = defaultRoute
          ? makeModuleAppPath(defaultRoute.id, warmDefaultSlot?.subPath ?? defaultRoute.path)
          : null;
        const currentAppPath = `${location.pathname}${location.search}`;
        const alreadyOnDefault = Boolean(
          defaultRoute && shell.workspaceLoc?.moduleId === defaultRoute.id,
        );
        if (shell.connectionReady && appPath && !alreadyOnDefault && currentAppPath !== appPath) {
          navigate(appPath);
        } else {
          shell.openDaemonPage();
        }
      },
      setThemePreference: (theme) => shell.setTheme(theme),
      setLocalePreference: (locale) => shell.setLocale(locale),
    }),
    [shell, poolManager, navigateModule, navigate, location.pathname, location.search],
  );

  const poolContextValue = useMemo(
    () => ({
      manager: poolManager,
      uiModules: shell.uiModules,
      host: hostAdapter,
    }),
    [poolManager, shell.uiModules, hostAdapter],
  );

  return (
    <SandboxPoolContext.Provider value={poolContextValue}>
      <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
        {viewKind !== 'workspace' && <div aria-hidden="true" className="ride-ambient-canvas" />}

        <AnimatePresence initial={false}>
          {viewKind === 'daemon' ? (
            <TierLayer key="tier-1-daemon">
              <DaemonScreen
                bridge={shell.bridge}
                booting={shell.booting}
                ready={shell.ready}
                connectionReady={shell.connectionReady}
                hasAvailableRoutes={shell.hasAvailableRoutes}
                url={shell.url}
                remoteUrl={shell.remoteUrl}
                daemons={shell.daemons}
                bundles={shell.bundles}
                bundleAliases={shell.bundleCatalog.aliases}
                bundleSync={shell.bundleSync}
                error={shell.error}
                theme={shell.theme}
                locale={shell.locale}
                onChangeTheme={(theme) => void shell.setTheme(theme)}
                onChangeLocale={(locale) => void shell.setLocale(locale)}
                onRetryBoot={shell.retryBoot}
                onRetrySync={shell.retrySync}
                onSwitchDaemon={shell.switchDaemon}
                onForgetDaemon={shell.forgetDaemon}
                onRefreshBundles={shell.refreshBundles}
                onEnterWorkspace={shell.enterWorkspace}
              />
            </TierLayer>
          ) : viewKind === 'not-found' ? (
            <TierLayer key="tier-not-found">
              <NotFoundScreen
                currentPath={`${location.pathname}${location.search}`}
                onGoHome={() => shell.openDaemonPage(false)}
              />
            </TierLayer>
          ) : (
            <TierLayer key="tier-2-workspace">
              <ResponsiveScaffold
                renderWindowChrome={false}
                breakpoint={breakpoint}
                onWindowChromeTopChange={handleWindowChromeTopChange}
              >
                <div
                  data-testid="host-ready-screen"
                  className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
                >
                  <ViewLayer active={Boolean(activeModuleView)} testId="tier-page-module">
                    <L2SandboxHost
                      mod={activeModuleView?.mod ?? null}
                      host={hostAdapter}
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      windowChromeTopPx={windowChromeTopPx}
                      subPath={activeModuleView?.subPath ?? '/'}
                      routeParams={activeModuleView?.routeParams ?? {}}
                    />
                  </ViewLayer>
                </div>
              </ResponsiveScaffold>
            </TierLayer>
          )}
        </AnimatePresence>

        <DesktopWindowChromeOverlay fallbackTestId={viewKind !== 'workspace' ? 'daemon-drag-region' : undefined} />
      </div>
    </SandboxPoolContext.Provider>
  );
}

export function App({ bridge }: { bridge?: HostBridge }) {
  return (
    <MotionConfig reducedMotion="user">
      <LazyMotion features={loadMotionFeatures} strict>
        <TooltipProvider>
          <ToastProvider>
            <HashRouter>
              <ShellInner bridge={bridge} />
            </HashRouter>
          </ToastProvider>
        </TooltipProvider>
      </LazyMotion>
    </MotionConfig>
  );
}

export default App;
