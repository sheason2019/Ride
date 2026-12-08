import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AnimatePresence, LazyMotion, MotionConfig } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import { ToastProvider, TooltipProvider, VIEW_SWITCH_TRANSITION, useToast } from '@ride/ui';

const loadMotionFeatures = () => import('./lib/motionFeatures').then((mod) => mod.default);
import {
  createHostModuleSdk,
  detectPlatform,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { CommandPalette } from './components/CommandPalette';
import { ImageLightbox, type LightboxImage } from './components/ImageLightbox';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { ModuleMountView, type LoadedEsmModule } from './microfrontends/ModuleMountView';
import { ChatScreen } from './modules/chat/ChatScreen';
import { SettingsScreen, type SettingsTabId } from './modules/settings/SettingsScreen';
import { WorkspaceScreen } from './modules/workspace/WorkspaceScreen';
import { DaemonScreen } from './screens/DaemonScreen';
import { EmptyWorkspaceScreen } from './screens/EmptyWorkspaceScreen';
import type { HostBridge } from './state/hostBridge';
import {
  findActiveModuleRoute,
  makeModuleRouteKey,
  resolveAppRouteTarget,
} from './state/moduleRoutes';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { useTheme } from './state/useTheme';
import { useViewportInsets } from './state/useViewportInsets';

function ShellInner({
  bridge,
  loadL1Module,
}: {
  bridge?: HostBridge;
  loadL1Module?: (url: string) => Promise<LoadedEsmModule>;
}) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();
  const shell = useHostShell(bridge);
  const breakpoint = useBreakpoint();
  const themeState = useTheme(shell.theme);
  const insets = useViewportInsets();
  const insetsRef = useRef(insets);
  insetsRef.current = insets;
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [lightboxImage, setLightboxImage] = useState<LightboxImage | null>(null);
  const [requestedSettingsTab, setRequestedSettingsTab] = useState<
    { tab: SettingsTabId; seq: number } | undefined
  >(undefined);

  const showDaemonScreen = !shell.connectionReady || shell.daemonPageOpen;

  const openSettingsTab = useCallback(
    (tab: SettingsTabId) => {
      setRequestedSettingsTab((prev) => ({ tab, seq: (prev?.seq ?? 0) + 1 }));
      shell.setActiveNav('settings');
    },
    [shell],
  );

  useEffect(() => {
    if (showDaemonScreen) {
      setCommandPaletteOpen(false);
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setCommandPaletteOpen((open) => !open);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [showDaemonScreen]);

  useEffect(() => {
    const win = window as unknown as { __RIDE_HANDLE_BACK__?: () => boolean };
    win.__RIDE_HANDLE_BACK__ = () => {
      if (lightboxImage) {
        setLightboxImage(null);
        return true;
      }
      if (commandPaletteOpen) {
        setCommandPaletteOpen(false);
        return true;
      }
      if (showDaemonScreen) {
        if (shell.connectionReady && shell.hasEnteredWorkspace) {
          shell.enterWorkspace();
          return true;
        }
        return false;
      }
      if (shell.activeNav !== shell.defaultNav) {
        shell.setActiveNav(shell.defaultNav);
        return true;
      }
      return false;
    };
    return () => {
      delete win.__RIDE_HANDLE_BACK__;
    };
  }, [lightboxImage, commandPaletteOpen, showDaemonScreen, shell]);

  const themeSnapshot: RideThemeSnapshot = useMemo(
    () => ({ mode: themeState.resolved, tokens: themeState.tokens }),
    [themeState.resolved, themeState.tokens],
  );
  const moduleContext: RideModuleContext = useMemo(
    () => ({
      agentId: shell.selectedAgentId,
      daemonUrl: shell.url,
      engineReady: shell.engineReady,
    }),
    [shell.selectedAgentId, shell.url, shell.engineReady],
  );

  const themeListenersRef = useRef(new Set<(snap: RideThemeSnapshot) => void>());
  const contextListenersRef = useRef(new Set<(ctx: RideModuleContext) => void>());
  const latestThemeRef = useRef(themeSnapshot);
  const latestContextRef = useRef(moduleContext);
  latestThemeRef.current = themeSnapshot;
  latestContextRef.current = moduleContext;

  useEffect(() => {
    for (const cb of themeListenersRef.current) cb(themeSnapshot);
  }, [themeSnapshot]);

  useEffect(() => {
    for (const cb of contextListenersRef.current) cb(moduleContext);
  }, [moduleContext]);

  const createSdkForModule = useCallback(
    (moduleId: string, capabilities?: string[], bundleId?: string): RideModuleSdk =>
      createHostModuleSdk({
        moduleId,
        bundleId,
        capabilities,
        legacyEngineActive: shell.legacyBridgeActive,
        extHttp: shell.bridge.extHttp,
        moduleExtHttp: shell.bridge.moduleExtHttp,
        getContext: async () => latestContextRef.current,
        subscribeContext: (cb) => {
          contextListenersRef.current.add(cb);
          return () => contextListenersRef.current.delete(cb);
        },
        getThemeSnapshot: () => latestThemeRef.current,
        onThemeChange: (cb) => {
          themeListenersRef.current.add(cb);
          return () => themeListenersRef.current.delete(cb);
        },
        navigateApp: async (targetRoute) => {
          const resolved = resolveAppRouteTarget(
            targetRoute,
            shell.sidebarRoutes,
            shell.settingsRoutes,
            shell.legacyBridgeActive,
            shell.defaultNav,
          );
          if (!resolved || resolved.kind === 'daemon' || !shell.connectionReady) {
            shell.openDaemonPage();
            return;
          }
          shell.enterWorkspace();
          if (resolved.settingsTab) {
            openSettingsTab(resolved.settingsTab as SettingsTabId);
          } else {
            shell.setActiveNav(resolved.nav);
          }
        },
        goBack: async () => {
          if (shell.connectionReady) {
            shell.enterWorkspace();
            shell.setActiveNav(shell.defaultNav);
          } else {
            shell.openDaemonPage();
          }
        },
        toast: (msg, sev) => showToast(msg, sev),
        getSafeAreaInsets: () => ({
          top: insetsRef.current.top,
          right: insetsRef.current.right,
          bottom: insetsRef.current.bottom,
          left: insetsRef.current.left,
        }),
        platform: detectPlatform(),
        locale: i18n.language,
      }),
    [shell, openSettingsTab, showToast, i18n.language],
  );

  const daemonLabel = shell.remoteUrl || t('daemonLocal');

  const activeSidebarRoute = useMemo(
    () => findActiveModuleRoute(shell.activeNav, shell.sidebarRoutes),
    [shell.activeNav, shell.sidebarRoutes],
  );

  return (
    <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
      <div aria-hidden="true" className="ride-ambient-canvas" />

      <AnimatePresence mode="wait" initial={false}>
        {showDaemonScreen ? (
          <m.div
            key="tier-1-daemon"
            initial={VIEW_SWITCH_TRANSITION.initial}
            animate={{
              ...VIEW_SWITCH_TRANSITION.animate,
              transition: VIEW_SWITCH_TRANSITION.enter,
            }}
            exit={{
              ...VIEW_SWITCH_TRANSITION.exit,
              transition: VIEW_SWITCH_TRANSITION.exitTransition,
            }}
            className="flex min-h-0 flex-1 flex-col overflow-hidden"
          >
            <DaemonScreen
              bridge={shell.bridge}
              booting={shell.booting}
              ready={shell.ready}
              connectionReady={shell.connectionReady}
              hasEnteredWorkspace={shell.hasEnteredWorkspace}
              url={shell.url}
              remoteUrl={shell.remoteUrl}
              daemons={shell.daemons}
              bundles={shell.bundles}
              uiModules={shell.uiModules}
              bundleSync={shell.bundleSync}
              error={shell.error}
              theme={shell.theme}
              locale={shell.locale}
              onChangeTheme={(theme) => void shell.setTheme(theme)}
              onChangeLocale={(locale) => void shell.setLocale(locale)}
              onRetryBoot={() => shell.boot({ preserveDaemonPage: true })}
              onRetrySync={shell.retrySync}
              onSwitchDaemon={shell.switchDaemon}
              onForgetDaemon={shell.forgetDaemon}
              onRefreshBundles={shell.refreshBundles}
              onEnterWorkspace={shell.enterWorkspace}
              onInteractDaemon={shell.markDaemonInteracted}
            />
          </m.div>
        ) : (
          <m.div
            key="tier-2-workspace"
            initial={VIEW_SWITCH_TRANSITION.initial}
            animate={{
              ...VIEW_SWITCH_TRANSITION.animate,
              transition: VIEW_SWITCH_TRANSITION.enter,
            }}
            exit={{
              ...VIEW_SWITCH_TRANSITION.exit,
              transition: VIEW_SWITCH_TRANSITION.exitTransition,
            }}
            className="flex min-h-0 flex-1 flex-col overflow-hidden"
          >
            <ResponsiveScaffold
              breakpoint={breakpoint}
              activeNav={shell.activeNav}
              onSelectNav={shell.setActiveNav}
              sidebarExpanded={shell.sidebarExpanded}
              onToggleSidebar={() => void shell.toggleSidebar()}
              theme={shell.theme}
              onChangeTheme={(theme) => void shell.setTheme(theme)}
              locale={shell.locale}
              onChangeLocale={(locale) => void shell.setLocale(locale)}
              daemonLabel={daemonLabel}
              daemonReady={shell.ready}
              connectionReady={shell.connectionReady}
              engineReady={shell.engineReady}
              legacyBridgeActive={shell.legacyBridgeActive}
              onOpenDaemonPage={shell.openDaemonPage}
              uiModules={shell.uiModules}
              agents={shell.agents}
              selectedAgentId={shell.selectedAgentId}
              onSelectAgent={shell.selectAgent}
              onOpenCommandPalette={() => setCommandPaletteOpen(true)}
            >
              <div
                data-testid="host-ready-screen"
                className="flex min-h-0 flex-1 flex-col overflow-hidden"
              >
                {shell.activeNav === 'empty' && (
                  <EmptyWorkspaceScreen
                    daemonLabel={daemonLabel}
                    onManageBundles={() => openSettingsTab('bundles')}
                    onOpenDaemonPage={shell.openDaemonPage}
                  />
                )}

                {shell.legacyBridgeActive && shell.activeNav === 'chat' && (
                  <ChatScreen
                    bridge={shell.bridge}
                    agents={shell.agents}
                    models={shell.models}
                    commands={shell.commands}
                    selectedAgentId={shell.selectedAgentId}
                    liveState={shell.liveState}
                    conversationTick={shell.conversationTick}
                    uiModules={shell.uiModules}
                    themeSnapshot={themeSnapshot}
                    isCompact={breakpoint === 'compact'}
                    onSelectAgent={shell.selectAgent}
                    onOpenSettings={() => shell.setActiveNav('settings')}
                    onPreviewImage={(src, alt) => setLightboxImage({ src, alt })}
                    overlayBlocked={Boolean(lightboxImage || commandPaletteOpen)}
                    createSdkForModule={createSdkForModule}
                    moduleContext={moduleContext}
                    loadL1Module={loadL1Module}
                  />
                )}

                {shell.legacyBridgeActive && shell.activeNav === 'workspace' && (
                  <WorkspaceScreen
                    bridge={shell.bridge}
                    agents={shell.agents}
                    selectedAgentId={shell.selectedAgentId}
                    uiModules={shell.uiModules}
                    onSelectAgentAndOpenChat={async (id) => {
                      await shell.selectAgent(id);
                      shell.setActiveNav('chat');
                    }}
                    onOpenModuleRoute={(bundle, mod) => {
                      const matched = shell.sidebarRoutes.find(
                        (r) => r.bundle === bundle && r.module === mod,
                      );
                      if (matched) {
                        shell.setActiveNav(
                          makeModuleRouteKey(matched.bundle, matched.module, matched.path),
                        );
                      } else {
                        shell.setActiveNav(shell.defaultNav);
                      }
                    }}
                  />
                )}

                {shell.activeNav === 'settings' && (
                  <SettingsScreen
                    key={requestedSettingsTab ? `tab-${requestedSettingsTab.seq}` : 'tab-default'}
                    bridge={shell.bridge}
                    theme={shell.theme}
                    onChangeTheme={shell.setTheme}
                    locale={shell.locale}
                    onChangeLocale={shell.setLocale}
                    bundles={shell.bundles}
                    uiModules={shell.uiModules}
                    onRefreshBundles={shell.refreshBundles}
                    daemonUrl={shell.url}
                    remoteUrl={shell.remoteUrl}
                    onOpenDaemonPage={shell.openDaemonPage}
                    themeSnapshot={themeSnapshot}
                    isCompact={breakpoint === 'compact'}
                    createSdkForModule={createSdkForModule}
                    moduleContext={moduleContext}
                    loadL1Module={loadL1Module}
                    legacyBridgeActive={shell.legacyBridgeActive}
                    requestedTab={requestedSettingsTab?.tab}
                  />
                )}

                {activeSidebarRoute && (
                  <div className="flex min-h-0 flex-1 flex-col overflow-y-auto p-4 sm:p-6">
                    <ModuleMountView
                      key={activeSidebarRoute.key}
                      mod={activeSidebarRoute.mod}
                      sdk={createSdkForModule(
                        activeSidebarRoute.module,
                        activeSidebarRoute.mod.ui.capabilities,
                        activeSidebarRoute.bundle,
                      )}
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      subPath={activeSidebarRoute.path}
                      loadL1Module={loadL1Module}
                    />
                  </div>
                )}
              </div>
            </ResponsiveScaffold>
          </m.div>
        )}
      </AnimatePresence>

      {!showDaemonScreen && (
        <>
          <CommandPalette
            open={commandPaletteOpen}
            onOpenChange={setCommandPaletteOpen}
            agents={shell.agents}
            uiModules={shell.uiModules}
            legacyBridgeActive={shell.legacyBridgeActive}
            onSelectAgent={shell.selectAgent}
            onSelectNav={shell.setActiveNav}
            onSelectSettingsTab={openSettingsTab}
            onChangeTheme={(theme) => void shell.setTheme(theme)}
            onOpenDaemonPage={shell.openDaemonPage}
          />

          <ImageLightbox image={lightboxImage} onClose={() => setLightboxImage(null)} />
        </>
      )}
    </div>
  );
}

export function App({
  bridge,
  loadL1Module,
}: {
  bridge?: HostBridge;
  loadL1Module?: (url: string) => Promise<LoadedEsmModule>;
}) {
  return (
    <MotionConfig reducedMotion="user">
      <LazyMotion features={loadMotionFeatures} strict>
        <TooltipProvider>
          <ToastProvider>
            <ShellInner bridge={bridge} loadL1Module={loadL1Module} />
          </ToastProvider>
        </TooltipProvider>
      </LazyMotion>
    </MotionConfig>
  );
}

export default App;
