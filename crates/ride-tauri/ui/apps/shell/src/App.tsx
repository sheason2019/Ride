import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { HashRouter, useLocation, useNavigate } from 'react-router';
import { AnimatePresence, useIsPresent } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Button,
  GlassSection,
  GlassSectionEmpty,
  ProgressRing,
  RideMotionProvider,
  ToastProvider,
  TooltipProvider,
  VIEW_SWITCH_TRANSITION,
  ViewLayer,
  useToast,
} from '@ride/ui';
import {
  type NavigationEntryItem,
  type NavigationStateSnapshot,
  type RideThemeSnapshot,
} from '@ride/sdk';
import shellPkg from '../package.json';
import { ModuleFrame, type ModuleFrameHostActions } from './components/ModuleFrame';
import { PermissionApprovalDialog } from './components/PermissionApprovalDialog';
import { DesktopTabStrip } from './layout/DesktopTabStrip';
import {
  DESKTOP_TITLEBAR_HEIGHT_PX,
  DesktopWindowChromeOverlay,
  useDesktopWindowChrome,
} from './layout/DesktopWindowChrome';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { CentralScreen } from './screens/CentralScreen';
import { NotFoundScreen } from './screens/NotFoundScreen';
import {
  closeAndroidEntryTask,
  focusAndroidMainActivity,
  getDedicatedEntryContext,
  moveAndroidEntryToBack,
  syncAndroidEntryTaskTitle,
} from './state/androidEntryBridge';
import { resolveModuleEntryUrl } from './state/hostApi';
import type { HostBridge } from './state/hostBridge';
import { resolveUiModuleTitle, type SyncedUiModule } from './state/hostTypes';
import {
  formatCentralRoute,
  makeModuleAppPath,
  normalizeRoutePath,
  parseAppPath,
  parseAppRoute,
} from './state/moduleRoutes';
import { installRideBackHandler, useBackHandler } from './state/backStack';
import { useAppUpdater } from './state/useAppUpdater';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { detectGlassTier, useTheme } from './state/useTheme';
import { useViewportInsets } from './state/useViewportInsets';
import {
  hasOwnModuleTitle,
  resolveWorkspaceTabTitle,
  useWorkspaceTabs,
} from './state/useWorkspaceTabs';

const SHELL_INFO = { id: 'tauri', version: shellPkg.version } as const;

function TierLayer({
  topOffsetPx = 0,
  children,
}: {
  topOffsetPx?: number;
  children: ReactNode;
}) {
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
      style={{
        ...(topOffsetPx ? { top: topOffsetPx } : undefined),
        ...(isPresent ? undefined : { pointerEvents: 'none' }),
      }}
      className="absolute inset-0 z-10 flex flex-col overflow-hidden"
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
  const dedicatedEntry = useMemo(() => getDedicatedEntryContext(), []);
  const appUpdater = useAppUpdater({
    bridge: shell.bridge,
    channelPref: shell.updateChannel,
    onChangeChannelPref: shell.setUpdateChannel,
    enabled: !dedicatedEntry && shell.sharedStateLoaded,
  });
  const showDesktopTabs = desktopChrome.isDesktopTauri && !dedicatedEntry;
  const contentTopOffsetPx = showDesktopTabs ? DESKTOP_TITLEBAR_HEIGHT_PX : 0;
  const guestWindowChromeTopPx = showDesktopTabs ? 0 : windowChromeTopPx;

  const appRoute = useMemo(
    () => parseAppRoute(location.pathname, location.search),
    [location.pathname, location.search],
  );

  const entryBaseModule = useMemo(() => {
    if (!shell.ready || !shell.workspaceLoc) return null;
    return shell.uiModules.find((m) => m.id === shell.workspaceLoc!.moduleId) ?? null;
  }, [shell.ready, shell.workspaceLoc, shell.uiModules]);

  const [webTargetState, setWebTargetState] = useState<{
    contextKey: string;
    seq: number;
    resolved: boolean;
    mod: SyncedUiModule | null;
  } | null>(null);

  const targetModuleId = shell.workspaceLoc?.moduleId ?? null;
  const targetContextKey =
    shell.ready && targetModuleId ? `${shell.url}::${targetModuleId}` : null;
  const currentModulesSeq = shell.lastModulesUpdate?.seq ?? 0;

  const matchingWebTarget =
    targetContextKey && webTargetState?.contextKey === targetContextKey
      ? webTargetState
      : null;

  const workspace = useWorkspaceTabs({
    tabbed: showDesktopTabs,
    locationPathname: location.pathname,
    locationSearch: location.search,
    navigate,
    url: shell.url,
    remoteUrl: shell.remoteUrl,
    ready: shell.ready,
    modules: shell.modules,
    uiModules: shell.uiModules,
    workspaceLoc: shell.workspaceLoc,
    entryBaseModule,
    resolvedWebTargetMod: matchingWebTarget?.mod ?? null,
    lastModulesUpdate: shell.lastModulesUpdate,
    bridge: shell.bridge,
    locale: i18n.language,
  });

  const canLookupWebTarget = Boolean(
    targetContextKey &&
      !entryBaseModule &&
      !workspace.openTabMod &&
      !workspace.isClosingRoute &&
      shell.bridge.moduleWebTarget,
  );

  useEffect(() => {
    if (!canLookupWebTarget || !targetContextKey || !targetModuleId) {
      return;
    }
    if (
      webTargetState &&
      webTargetState.contextKey === targetContextKey &&
      webTargetState.resolved &&
      webTargetState.seq === currentModulesSeq
    ) {
      return;
    }
    let cancelled = false;
    void (async () => {
      try {
        const target = (await shell.bridge.moduleWebTarget?.(targetModuleId)) ?? null;
        if (cancelled) return;
        setWebTargetState({
          contextKey: targetContextKey,
          seq: currentModulesSeq,
          resolved: true,
          mod: target,
        });
      } catch (err) {
        console.warn(`[App] failed to resolve module web target \`${targetModuleId}\`:`, err);
        if (cancelled) return;
        setWebTargetState((prev) =>
          prev && prev.contextKey === targetContextKey && prev.resolved
            ? { ...prev, seq: currentModulesSeq }
            : {
                contextKey: targetContextKey,
                seq: currentModulesSeq,
                resolved: true,
                mod: null,
              },
        );
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [
    canLookupWebTarget,
    targetContextKey,
    targetModuleId,
    currentModulesSeq,
    shell.bridge,
    webTargetState,
  ]);

  const routeBaseModule = entryBaseModule ?? workspace.openTabMod ?? matchingWebTarget?.mod ?? null;
  const resolvingBaseModule =
    canLookupWebTarget && !entryBaseModule && !workspace.openTabMod && !matchingWebTarget?.resolved;

  const isWorkspaceResolving =
    appRoute.tier === 'workspace' &&
    !routeBaseModule &&
    (shell.booting ||
      (!shell.ready && !shell.error) ||
      (shell.ready &&
        shell.moduleSync.phase !== 'error' &&
        (!shell.uiModulesLoaded ||
          (!shell.connectionReady && shell.moduleSync.phase !== 'ready'))) ||
      resolvingBaseModule);

  const topFrame =
    showDesktopTabs
      ? (workspace.frames.find((f) => f.id === workspace.activeTabId) ?? null)
      : workspace.frames.length > 0
        ? workspace.frames[workspace.frames.length - 1]
        : null;
  const activeModule = topFrame?.mod ?? null;
  const currentAppPath = `${location.pathname}${location.search}`;

  const viewKind = useMemo<'central' | 'workspace' | 'resolving' | 'not-found'>(() => {
    if (appRoute.tier === 'root' || appRoute.tier === 'central') {
      return 'central';
    }
    if (appRoute.tier === 'workspace') {
      if (routeBaseModule) return 'workspace';
      if (isWorkspaceResolving) return 'resolving';
      return 'not-found';
    }
    return 'not-found';
  }, [appRoute.tier, routeBaseModule, isWorkspaceResolving]);

  const pendingModuleCount = shell.pendingPermissions.length;

  // Sync desktop document title with active tab.
  useEffect(() => {
    if (!showDesktopTabs || typeof document === 'undefined') return;
    if (viewKind === 'workspace' && topFrame) {
      document.title = `${resolveWorkspaceTabTitle(topFrame, i18n.language)} — Ride`;
    } else {
      document.title = 'Ride';
    }
  }, [showDesktopTabs, viewKind, topFrame, i18n.language]);

  const openModulePermissionSettings = useCallback(
    (moduleId: string, permission?: string) => {
      const route = formatCentralRoute({ kind: 'module', moduleId, permission });
      if (dedicatedEntry) {
        focusAndroidMainActivity(route);
        return;
      }
      if (showDesktopTabs) {
        workspace.activateCentralTab(route);
        return;
      }
      workspace.clearStack();
      shell.openCentralPage(true, moduleId, permission);
    },
    [dedicatedEntry, showDesktopTabs, workspace, shell],
  );

  // Surface denied/rejected permission guidance through the unified
  // PermissionApprovalDialog instead of a fleeting auto-dismissing toast.
  const [dismissedGuideSeq, setDismissedGuideSeq] = useState(0);
  const activePermissionGuide =
    shell.lastPermissionGuide && shell.lastPermissionGuide.seq > dismissedGuideSeq
      ? shell.lastPermissionGuide
      : null;
  const dismissPermissionGuide = useCallback(() => {
    if (shell.lastPermissionGuide) {
      setDismissedGuideSeq(shell.lastPermissionGuide.seq);
    }
  }, [shell.lastPermissionGuide]);

  const performContainerBack = useCallback(
    (moveDedicatedToBack = false): boolean => {
      if (showDesktopTabs) {
        if (workspace.activeTabId) {
          return workspace.closeTab(workspace.activeTabId);
        }
        workspace.activateCentralTab('/central/detail');
        return true;
      }
      if (workspace.popStack()) {
        return true;
      }
      if (dedicatedEntry) {
        if (moveDedicatedToBack) {
          moveAndroidEntryToBack();
          return true;
        }
        return false;
      }
      shell.openCentralPage(true);
      return true;
    },
    [showDesktopTabs, workspace, dedicatedEntry, shell],
  );

  useEffect(() => installRideBackHandler(), []);

  useBackHandler(() => {
    if (viewKind !== 'workspace') {
      return false;
    }
    return performContainerBack(false);
  });

  useEffect(() => {
    if (!dedicatedEntry || !routeBaseModule) return;
    const taskTitle = hasOwnModuleTitle(routeBaseModule)
      ? resolveUiModuleTitle(routeBaseModule, i18n.language)
      : dedicatedEntry.title || routeBaseModule.id;
    syncAndroidEntryTaskTitle(taskTitle);
  }, [dedicatedEntry, routeBaseModule, i18n.language]);

  useEffect(() => {
    if (!dedicatedEntry || typeof window === 'undefined') return undefined;
    const win = window as Window & {
      __rideOnEntryNavigate?: (moduleId: string, subPath: string) => void;
    };
    win.__rideOnEntryNavigate = (moduleId: string, subPath: string) => {
      workspace.clearStack();
      navigate(makeModuleAppPath(moduleId, subPath), { replace: true });
    };
    return () => {
      delete win.__rideOnEntryNavigate;
    };
  }, [dedicatedEntry, workspace, navigate]);

  useEffect(() => {
    if (!dedicatedEntry) return;
    if (
      !shell.ready ||
      !shell.connectionReady ||
      !shell.modulesLoaded ||
      routeBaseModule ||
      resolvingBaseModule
    ) {
      return;
    }
    if (
      shell.workspaceLoc?.moduleId === dedicatedEntry.moduleId &&
      (!shell.bridge.moduleWebTarget ||
        (matchingWebTarget?.resolved && matchingWebTarget.seq === currentModulesSeq))
    ) {
      closeAndroidEntryTask();
    }
  }, [
    dedicatedEntry,
    shell.ready,
    shell.connectionReady,
    shell.modulesLoaded,
    shell.workspaceLoc?.moduleId,
    shell.bridge.moduleWebTarget,
    routeBaseModule,
    resolvingBaseModule,
    matchingWebTarget,
    currentModulesSeq,
  ]);

  const effectiveNativeVibrancy = themeState.nativeVibrancy && !desktopChrome.windowState.fullscreen;
  const effectiveGlassTier = detectGlassTier(effectiveNativeVibrancy);
  const themeSnapshot: RideThemeSnapshot = useMemo(
    () => ({
      mode: themeState.resolved,
      nativeVibrancy: effectiveNativeVibrancy,
      glassTier: effectiveGlassTier,
    }),
    [themeState.resolved, effectiveNativeVibrancy, effectiveGlassTier],
  );

  const centralLabel = shell.remoteUrl || t('centralLocal');

  const navigationState: NavigationStateSnapshot = useMemo(() => {
    const entries: NavigationEntryItem[] = shell.uiModules.map((mod) => ({
      moduleId: mod.id,
      appPath: makeModuleAppPath(mod.id, '/'),
      label: resolveUiModuleTitle(mod, i18n.language),
      hostRole: mod.host_role,
    }));
    const modulesSignature = `${shell.lastModulesUpdate?.seq ?? 0}:${shell.modules
      .map((m) => `${m.id}@${m.version}:${m.enabled}`)
      .join('|')}`;
    return {
      entries,
      activeAppPath: topFrame?.appPath ?? currentAppPath,
      activeModuleId: activeModule?.id ?? null,
      centralLabel,
      centralReady: shell.ready,
      connectionReady: shell.connectionReady,
      pendingModuleCount,
      modulesSignature,
    };
  }, [
    shell.uiModules,
    shell.modules,
    shell.lastModulesUpdate?.seq,
    i18n.language,
    activeModule?.id,
    shell.ready,
    shell.connectionReady,
    topFrame?.appPath,
    currentAppPath,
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
    if (update.warning) {
      showToast(
        t(update.reason === 'hot_reload' ? 'moduleHotReloadWarning' : 'moduleSyncWarning', {
          message: update.warning,
        }),
        'warning',
      );
    }
  }, [shell.lastModulesUpdate, showToast, t]);

  const handleOpenEntry = useCallback(
    (moduleId: string) => {
      if (showDesktopTabs && workspace.tabs.some((tab) => tab.id === moduleId)) {
        workspace.activateTab(moduleId);
        return;
      }
      shell.openEntry(moduleId);
    },
    [showDesktopTabs, workspace, shell],
  );

  const hostActions: ModuleFrameHostActions = useMemo(
    () => ({
      navigateApp: async (targetRoute, options) => {
        const resolved = parseAppPath(targetRoute);
        if (resolved.tier === 'not-found') {
          if (!showDesktopTabs) workspace.clearStack();
          navigate(normalizeRoutePath(targetRoute));
          return;
        }
        if (resolved.tier === 'root' || resolved.tier === 'central') {
          const targetCentralPath = resolved.tier === 'root' ? '/central' : resolved.canonicalPath;
          if (dedicatedEntry) {
            focusAndroidMainActivity(targetCentralPath);
            return;
          }
          if (showDesktopTabs) {
            workspace.activateCentralTab(targetCentralPath);
            return;
          }
          workspace.clearStack();
          navigate(targetCentralPath);
          return;
        }
        const targetMod =
          shell.uiModules.find((m) => m.id === resolved.moduleId) ??
          workspace.findOpenModule(resolved.moduleId) ??
          (await shell.bridge.moduleWebTarget?.(resolved.moduleId)) ??
          null;
        if (!targetMod) {
          throw new Error(`Module is not available: ${resolved.moduleId}`);
        }
        if (!resolveModuleEntryUrl(targetMod, undefined, resolved.subPath, shell.url)) {
          throw new Error(`Invalid module route: ${targetRoute}`);
        }
        if (showDesktopTabs) {
          workspace.openOrFocusTab({
            mod: targetMod,
            subPath: resolved.subPath,
            appPath: resolved.appPath,
            customTitle: options?.title?.trim(),
            openerTabId: options?.push ? workspace.activeTabId : null,
          });
          return;
        }
        const windowTitle =
          options?.title?.trim() ||
          (hasOwnModuleTitle(targetMod)
            ? resolveUiModuleTitle(targetMod, i18n.language)
            : resolved.moduleId);
        if (options?.push) {
          if (!workspace.baseFrame || resolved.moduleId !== workspace.baseFrame.mod.id) {
            const opened = await shell.bridge.openEntryWindow?.({
              centralKey: shell.remoteUrl,
              moduleId: resolved.moduleId,
              subPath: resolved.subPath,
              title: windowTitle,
            });
            if (opened) {
              return;
            }
          }
          if (workspace.baseFrame) {
            workspace.pushFrame(targetMod, resolved.subPath, resolved.appPath, options?.title?.trim());
            return;
          }
        }
        if (dedicatedEntry && resolved.moduleId !== dedicatedEntry.moduleId) {
          const opened = await shell.bridge.openEntryWindow?.({
            centralKey: shell.remoteUrl,
            moduleId: resolved.moduleId,
            subPath: resolved.subPath,
            title: windowTitle,
          });
          if (opened) {
            return;
          }
        }
        workspace.replaceRootFrame(targetMod, resolved.subPath, resolved.appPath);
      },
      goBack: async () => {
        performContainerBack(true);
      },
      setTheme: shell.setTheme,
      setLocale: shell.setLocale,
      ensurePermission: async (moduleId, permission, options) => {
        if (!shell.bridge.permissionEnsure) {
          throw new Error('Host permission queries are unavailable');
        }
        return shell.bridge.permissionEnsure(moduleId, permission, options);
      },
      openPermissionSettings: async (moduleId, permission) => {
        openModulePermissionSettings(moduleId, permission);
      },
    }),
    [
      shell,
      navigate,
      workspace,
      dedicatedEntry,
      showDesktopTabs,
      i18n.language,
      openModulePermissionSettings,
      performContainerBack,
    ],
  );

  const showDedicatedEntryBoot =
    Boolean(dedicatedEntry) &&
    viewKind !== 'workspace' &&
    (isWorkspaceResolving ||
      shell.booting ||
      (!shell.ready && !shell.error) ||
      (shell.ready && !routeBaseModule && !shell.modulesLoaded));

  const showDedicatedEntryError =
    Boolean(dedicatedEntry) && !shell.ready && Boolean(shell.error) && !shell.booting;

  const renderWorkspaceScaffold = () => (
    <ResponsiveScaffold
      chrome={desktopChrome}
      renderWindowChrome={false}
      breakpoint={breakpoint}
    >
      <div
        data-testid="host-ready-screen"
        className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
      >
        {workspace.frames.map((frame, index) => {
          const isActive = showDesktopTabs
            ? viewKind === 'workspace' && frame.id === workspace.activeTabId
            : index === workspace.frames.length - 1;
          return (
            <ViewLayer
              key={frame.key}
              active={isActive}
              testId={index === 0 ? 'tier-page-module' : `tier-page-module-${frame.key}`}
            >
              <ModuleFrame
                mod={frame.mod}
                instanceKey={frame.key}
                subPath={frame.subPath}
                active={isActive}
                host={{
                  ...hostActions,
                  onGuestSubPathChange: (nextSubPath, replace) =>
                    workspace.syncFrameSubPath(frame.key, nextSubPath, replace),
                  onUnconsumedBack: () => {
                    if (!isActive) return;
                    void performContainerBack(true);
                  },
                }}
                themeSnapshot={themeSnapshot}
                locale={i18n.language}
                navigationState={navigationState}
                preferences={shellPreferences}
                shellInfo={SHELL_INFO}
                windowChromeTopPx={guestWindowChromeTopPx}
                allowedCentralUrl={shell.url}
              />
            </ViewLayer>
          );
        })}
      </div>
    </ResponsiveScaffold>
  );

  return (
    <div
      data-desktop-tabs={showDesktopTabs ? 'true' : undefined}
      className="relative flex h-full w-full flex-col overflow-hidden text-foreground"
    >
      <div aria-hidden="true" className="ride-ambient-canvas" />

      {showDesktopTabs && (workspace.frames.length > 0 || viewKind === 'workspace') && (
        <ViewLayer
          active={viewKind === 'workspace'}
          testId="tier-layer-workspace"
          style={contentTopOffsetPx ? { top: contentTopOffsetPx } : undefined}
        >
          {renderWorkspaceScaffold()}
        </ViewLayer>
      )}

      <AnimatePresence initial={false}>
        {showDedicatedEntryError ? (
          <TierLayer key="tier-entry-error" topOffsetPx={contentTopOffsetPx}>
            <div
              data-testid="entry-window-error"
              className="flex h-full w-full items-center justify-center p-6"
            >
              <GlassSection variant="card" className="w-full max-w-sm">
                <GlassSectionEmpty
                  action={
                    <Button variant="cobalt" size="sm" onClick={() => void shell.retryBoot()}>
                      {t('retry')}
                    </Button>
                  }
                >
                  {shell.error?.message || t('failureTransport')}
                </GlassSectionEmpty>
              </GlassSection>
            </div>
          </TierLayer>
        ) : showDedicatedEntryBoot ? (
          <TierLayer key="tier-entry-booting" topOffsetPx={contentTopOffsetPx}>
            <div
              data-testid="entry-window-booting"
              className="flex h-full w-full items-center justify-center p-6"
            >
              <div className="flex flex-col items-center gap-3">
                <ProgressRing size={22} />
                <p
                  className={
                    dedicatedEntry?.title === dedicatedEntry?.moduleId
                      ? 'font-mono text-xs text-muted-foreground'
                      : 'text-xs text-muted-foreground'
                  }
                >
                  {dedicatedEntry?.title}
                </p>
              </div>
            </div>
          </TierLayer>
        ) : viewKind === 'resolving' ? (
          <TierLayer key="tier-workspace-resolving" topOffsetPx={contentTopOffsetPx}>
            <div
              data-testid="workspace-resolving-screen"
              className="flex h-full w-full items-center justify-center p-6"
            >
              <ProgressRing size={22} />
            </div>
          </TierLayer>
        ) : viewKind === 'central' ? (
          <TierLayer key="tier-1-central" topOffsetPx={contentTopOffsetPx}>
            <CentralScreen
              bridge={shell.bridge}
              updater={appUpdater}
              booting={shell.booting}
              ready={shell.ready}
              connectionReady={shell.connectionReady}
              url={shell.url}
              remoteUrl={shell.remoteUrl}
              centrals={shell.centrals}
              centralStatuses={shell.centralStatuses}
              modules={shell.modules}
              modulesLoaded={shell.modulesLoaded}
              entries={shell.uiModules}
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
              onOpenEntry={handleOpenEntry}
            />
          </TierLayer>
        ) : viewKind === 'not-found' ? (
          <TierLayer key="tier-not-found" topOffsetPx={contentTopOffsetPx}>
            <NotFoundScreen
              currentPath={currentAppPath}
              onGoHome={() =>
                showDesktopTabs
                  ? workspace.activateCentralTab('/central')
                  : shell.openCentralPage(false)
              }
            />
          </TierLayer>
        ) : !showDesktopTabs ? (
          <TierLayer key="tier-2-workspace" topOffsetPx={contentTopOffsetPx}>
            {renderWorkspaceScaffold()}
          </TierLayer>
        ) : null}
      </AnimatePresence>

      <PermissionApprovalDialog
        pending={shell.pendingPermissions}
        guide={activePermissionGuide}
        onResolve={shell.resolvePermission}
        onOpenSettings={openModulePermissionSettings}
        onDismissGuide={dismissPermissionGuide}
      />

      <DesktopWindowChromeOverlay
        chrome={desktopChrome}
        tabBar={
          showDesktopTabs ? (
            <DesktopTabStrip
              tabs={workspace.frames}
              activeTabId={viewKind === 'workspace' ? workspace.activeTabId : null}
              centralActive={viewKind === 'central'}
              pendingModuleCount={pendingModuleCount}
              locale={i18n.language}
              onActivateCentral={() => workspace.activateCentralTab()}
              onActivateTab={workspace.activateTab}
              onCloseTab={workspace.closeTab}
              onReloadTab={workspace.reloadTab}
              onCloseOtherTabs={workspace.closeOtherTabs}
              onCloseTabsToRight={workspace.closeTabsToRight}
              onCloseAllTabs={workspace.closeAllTabs}
            />
          ) : undefined
        }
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
          <HashRouter useTransitions={false}>
            <ShellInner bridge={bridge} />
          </HashRouter>
        </ToastProvider>
      </TooltipProvider>
    </RideMotionProvider>
  );
}

export default App;
