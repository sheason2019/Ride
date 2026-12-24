import { useCallback, useEffect, useMemo, useRef, type ReactNode } from 'react';
import { HashRouter, useLocation, useNavigate } from 'react-router';
import { AnimatePresence, useIsPresent } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  RideMotionProvider,
  ToastProvider,
  TooltipProvider,
  VIEW_SWITCH_TRANSITION,
  ViewLayer,
  useToast,
} from '@ride/ui';
import {
  installNativeContextMenuGuard,
  type NavigationRouteItem,
  type NavigationStateSnapshot,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { ModuleFrame, type ModuleFrameHostActions } from './components/ModuleFrame';
import {
  DesktopWindowChromeOverlay,
  useDesktopWindowChrome,
} from './layout/DesktopWindowChrome';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { CentralScreen } from './screens/CentralScreen';
import { NotFoundScreen } from './screens/NotFoundScreen';
import type { HostBridge } from './state/hostBridge';
import {
  makeAppPathFromNav,
  makeModuleAppPath,
  normalizeRoutePath,
  resolveAppRouteTarget,
  safeDecodeUriComponent,
} from './state/moduleRoutes';
import { installRideBackHandler, useBackHandler } from './state/backStack';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { hasPendingApprovals } from './state/useModuleManager';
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
  const desktopChrome = useDesktopWindowChrome();
  const windowChromeTopPx = desktopChrome.windowChromeTopPx;

  const activeModule = useMemo(() => {
    if (!shell.connectionReady) return null;
    const loc = shell.workspaceLoc;
    if (!loc) return null;
    return shell.uiModules.find((m) => m.id === loc.moduleId) ?? null;
  }, [shell.connectionReady, shell.workspaceLoc, shell.uiModules]);

  const viewKind = useMemo<'central' | 'workspace' | 'not-found'>(() => {
    const p = location.pathname;
    if (p === '/' || p === '/central' || p === '/central/detail' || p === '/central/candidates') {
      return 'central';
    }
    if (p.startsWith('/central/modules/')) {
      const rawId = p.slice('/central/modules/'.length);
      if (!rawId || rawId.includes('/')) return 'not-found';
      const modId = safeDecodeUriComponent(rawId);
      return shell.modules.some((b) => b.id === modId) ? 'central' : 'not-found';
    }
    if (shell.workspaceLoc) {
      return activeModule ? 'workspace' : 'not-found';
    }
    return 'not-found';
  }, [location.pathname, shell.modules, shell.workspaceLoc, activeModule]);

  const pendingModuleCount = useMemo(
    () => shell.modules.filter((b) => hasPendingApprovals(b)).length,
    [shell.modules],
  );

  // A module package an agent published with dangerous permissions lands pending:
  // toast once when it first appears (or its pending set changes), with a
  // button straight to the approval list. The first loaded listing is the
  // baseline — modules pending since before this shell loaded must not
  // announce themselves as news, while a listing that loads empty still
  // baselines (so the first runtime publish on an empty central toasts).
  // A central switch re-baselines on its first loaded listing.
  const seenPendingModulesRef = useRef<Map<string, string> | null>(null);
  const seenPendingCentralRef = useRef(shell.url);
  useEffect(() => {
    if (seenPendingCentralRef.current !== shell.url) {
      seenPendingCentralRef.current = shell.url;
      seenPendingModulesRef.current = null;
    }
    if (!shell.modulesLoaded) return;
    const pending = shell.modules.filter((b) => hasPendingApprovals(b));
    const signature = (b: (typeof pending)[number]) =>
      `${b.version}:${(b.pending_permissions ?? []).join(',')}`;
    let seen = seenPendingModulesRef.current;
    if (seen === null) {
      seen = new Map(pending.map((b) => [b.id, signature(b)]));
      seenPendingModulesRef.current = seen;
      return;
    }
    for (const module of pending) {
      const sig = signature(module);
      if (seen.get(module.id) !== sig) {
        seen.set(module.id, sig);
        showToast(t('modulePendingApprovalNotice', { name: module.id }), 'warning', {
          label: t('moduleReviewAction'),
          onClick: () => shell.openCentralPage(true),
        });
      }
    }
    for (const id of [...seen.keys()]) {
      if (!pending.some((b) => b.id === id)) seen.delete(id);
    }
  }, [shell, shell.modules, shell.modulesLoaded, shell.url, showToast, t]);

  const handleGlobalShortcut = useCallback(
    (e: Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey'>): boolean => {
      if (viewKind !== 'workspace') return false;
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return false;
      if (e.key === ',') {
        if (shell.settingsRoutes.length > 0) {
          shell.setActiveNav(shell.settingsRoutes[0].key);
        } else {
          shell.openCentralPage(true);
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
  // back to the central page. At CentralScreen or NotFoundScreen this yields to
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
    shell.openCentralPage();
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

  const centralLabel = shell.remoteUrl || t('centralLocal');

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
      centralLabel,
      centralReady: shell.ready,
      connectionReady: shell.connectionReady,
      pendingModuleCount,
    };
  }, [
    shell.sidebarRoutes,
    shell.settingsRoutes,
    shell.activeNav,
    shell.ready,
    shell.connectionReady,
    location.pathname,
    location.search,
    centralLabel,
    pendingModuleCount,
  ]);

  const shellPreferences = useMemo(
    () => ({
      theme: shell.theme,
      locale: shell.locale,
    }),
    [shell.theme, shell.locale],
  );

  const lastToastedSeqRef = useRef(0);
  useEffect(() => {
    const update = shell.lastModulesUpdate;
    if (!update || update.seq <= lastToastedSeqRef.current) return;
    lastToastedSeqRef.current = update.seq;
    if (update.reason !== 'hot_reload') return;
    if (update.warning) {
      showToast(t('moduleHotReloadWarning', { message: update.warning }), 'warning');
      return;
    }
    for (const modId of update.changed_modules) {
      const mod = update.ui_modules.find((m) => m.id === modId);
      if (mod) {
        showToast(
          t('moduleHotReloadedNotice', { name: modId, version: mod.version }),
          'info',
        );
      } else {
        showToast(t('moduleDisabledNotice', { name: modId }), 'info');
      }
    }
  }, [shell.lastModulesUpdate, showToast, t]);

  const hostActions: ModuleFrameHostActions = useMemo(
    () => ({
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
        if (resolved.kind === 'central') {
          shell.openCentralPage(Boolean(resolved.openDetail), resolved.moduleId);
          return;
        }
        navigate(resolved.appPath);
      },
      goBack: async () => {
        const allRoutes = [...shell.sidebarRoutes, ...shell.settingsRoutes];
        const defaultRoute = shell.defaultNav
          ? (allRoutes.find((r) => r.key === shell.defaultNav) ?? null)
          : null;
        const appPath = defaultRoute
          ? makeModuleAppPath(defaultRoute.id, defaultRoute.path)
          : null;
        const currentAppPath = `${location.pathname}${location.search}`;
        const alreadyOnDefault = Boolean(
          defaultRoute && shell.workspaceLoc?.moduleId === defaultRoute.id,
        );
        if (shell.connectionReady && appPath && !alreadyOnDefault && currentAppPath !== appPath) {
          navigate(appPath);
        } else {
          shell.openCentralPage();
        }
      },
      setTheme: shell.setTheme,
      setLocale: shell.setLocale,
    }),
    [shell, navigate, location.pathname, location.search],
  );

  return (
    <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
      {viewKind !== 'workspace' && <div aria-hidden="true" className="ride-ambient-canvas" />}

      <AnimatePresence initial={false}>
        {viewKind === 'central' ? (
          <TierLayer key="tier-1-central">
            <CentralScreen
              bridge={shell.bridge}
              booting={shell.booting}
              ready={shell.ready}
              connectionReady={shell.connectionReady}
              hasAvailableRoutes={shell.hasAvailableRoutes}
              url={shell.url}
              remoteUrl={shell.remoteUrl}
              centrals={shell.centrals}
              modules={shell.modules}
              moduleSync={shell.moduleSync}
              error={shell.error}
              theme={shell.theme}
              locale={shell.locale}
              onChangeTheme={(theme) => void shell.setTheme(theme)}
              onChangeLocale={(locale) => void shell.setLocale(locale)}
              onRetryBoot={shell.retryBoot}
              onRetrySync={shell.retrySync}
              onSwitchCentral={shell.switchCentral}
              onForgetCentral={shell.forgetCentral}
              onRefreshModules={shell.refreshModules}
              onEnterWorkspace={shell.enterWorkspace}
            />
          </TierLayer>
        ) : viewKind === 'not-found' ? (
          <TierLayer key="tier-not-found">
            <NotFoundScreen
              currentPath={`${location.pathname}${location.search}`}
              onGoHome={() => shell.openCentralPage(false)}
            />
          </TierLayer>
        ) : (
          <TierLayer key="tier-2-workspace">
            <ResponsiveScaffold
              chrome={desktopChrome}
              renderWindowChrome={false}
              breakpoint={breakpoint}
            >
              <div
                data-testid="host-ready-screen"
                className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
              >
                <ViewLayer active={Boolean(activeModule)} testId="tier-page-module">
                  <ModuleFrame
                    mod={activeModule}
                    host={hostActions}
                    themeSnapshot={themeSnapshot}
                    locale={i18n.language}
                    navigationState={navigationState}
                    preferences={shellPreferences}
                    windowChromeTopPx={windowChromeTopPx}
                  />
                </ViewLayer>
              </div>
            </ResponsiveScaffold>
          </TierLayer>
        )}
      </AnimatePresence>

      <DesktopWindowChromeOverlay
        chrome={desktopChrome}
        fallbackTestId={viewKind !== 'workspace' ? 'central-drag-region' : undefined}
      />
    </div>
  );
}

export function App({ bridge }: { bridge?: HostBridge }) {
  return (
    <RideMotionProvider>
      <TooltipProvider>
        <ToastProvider>
          <HashRouter>
            <ShellInner bridge={bridge} />
          </HashRouter>
        </ToastProvider>
      </TooltipProvider>
    </RideMotionProvider>
  );
}

export default App;
