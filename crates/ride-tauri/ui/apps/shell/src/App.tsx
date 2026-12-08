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
import { SettingsScreen } from './modules/settings/SettingsScreen';
import { WorkspaceScreen } from './modules/workspace/WorkspaceScreen';
import { DaemonScreen } from './screens/DaemonScreen';
import type { HostBridge } from './state/hostBridge';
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

  const showDaemonScreen = !shell.engineReady || shell.daemonPageOpen;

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
        if (shell.engineReady && shell.hasEnteredWorkspace) {
          shell.enterWorkspace();
          return true;
        }
        return false;
      }
      if (shell.activeNav !== 'chat') {
        shell.setActiveNav('chat');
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
        extHttp: shell.bridge.extHttp,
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
          if (targetRoute === '/daemon') {
            shell.openDaemonPage();
            return;
          }
          if (!shell.engineReady) {
            shell.openDaemonPage();
            return;
          }
          shell.enterWorkspace();
          if (targetRoute === '/chat' || targetRoute === '/') {
            shell.setActiveNav('chat');
          } else if (targetRoute === '/workspace') {
            shell.setActiveNav('workspace');
          } else if (targetRoute === '/settings') {
            shell.setActiveNav('settings');
          }
        },
        goBack: async () => {
          if (shell.engineReady) {
            shell.enterWorkspace();
            shell.setActiveNav('chat');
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
    [shell, showToast, i18n.language],
  );

  const daemonLabel = shell.remoteUrl || t('daemonLocal');

  const activeSidebarMod = useMemo(() => {
    if (!shell.activeNav.startsWith('mod:')) return null;
    const key = shell.activeNav.slice(4);
    return shell.uiModules.find((m) => `${m.bundle}/${m.module}` === key) ?? null;
  }, [shell.activeNav, shell.uiModules]);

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
              engineReady={shell.engineReady}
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
              onRetryBoot={shell.boot}
              onRetrySync={shell.retrySync}
              onSwitchDaemon={shell.switchDaemon}
              onForgetDaemon={shell.forgetDaemon}
              onRefreshBundles={shell.refreshBundles}
              onEnterWorkspace={shell.enterWorkspace}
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
              engineReady={shell.engineReady}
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
                {shell.activeNav === 'chat' && (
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

                {shell.activeNav === 'workspace' && (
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
                      const found = shell.uiModules.find(
                        (m) => m.bundle === bundle && m.module === mod,
                      );
                      if (found?.ui.routes.some((r) => r.placement === 'sidebar')) {
                        shell.setActiveNav(`mod:${bundle}/${mod}`);
                      } else {
                        shell.setActiveNav('chat');
                      }
                    }}
                  />
                )}

                {shell.activeNav === 'settings' && (
                  <SettingsScreen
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
                  />
                )}

                {activeSidebarMod && (
                  <div className="flex-1 overflow-y-auto p-4 sm:p-6">
                    <ModuleMountView
                      mod={activeSidebarMod}
                      sdk={createSdkForModule(
                        activeSidebarMod.module,
                        activeSidebarMod.ui.capabilities,
                        activeSidebarMod.bundle,
                      )}
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      subPath={
                        activeSidebarMod.ui.routes.find((r) => r.placement === 'sidebar')?.path
                      }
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
            onSelectAgent={shell.selectAgent}
            onSelectNav={shell.setActiveNav}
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
