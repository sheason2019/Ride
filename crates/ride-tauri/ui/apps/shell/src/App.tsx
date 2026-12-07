import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { ToastProvider, useToast } from '@ride/ui';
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
import { BootScreen } from './screens/BootScreen';
import { BundleSyncScreen } from './screens/BundleSyncScreen';
import { DaemonManager } from './screens/DaemonManager';
import { EngineBootstrapScreen } from './screens/EngineBootstrapScreen';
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
  const [forceBootstrap, setForceBootstrap] = useState(false);
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [lightboxImage, setLightboxImage] = useState<LightboxImage | null>(null);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setCommandPaletteOpen((open) => !open);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);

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
      if (shell.daemonDialogOpen) {
        shell.setDaemonDialogOpen(false);
        return true;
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
  }, [lightboxImage, commandPaletteOpen, shell]);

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
    (moduleId: string): RideModuleSdk =>
      createHostModuleSdk({
        moduleId,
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
          if (targetRoute === '/chat' || targetRoute === '/') {
            shell.setActiveNav('chat');
          } else if (targetRoute === '/workspace') {
            shell.setActiveNav('workspace');
          } else if (targetRoute === '/settings') {
            shell.setActiveNav('settings');
          }
        },
        goBack: async () => {
          shell.setActiveNav('chat');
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
  const effectivePhase =
    forceBootstrap && !shell.engineReady && shell.ready ? 'bootstrap' : shell.phase;

  const activeSidebarMod = useMemo(() => {
    if (!shell.activeNav.startsWith('mod:')) return null;
    const key = shell.activeNav.slice(4);
    return shell.uiModules.find((m) => `${m.bundle}/${m.module}` === key) ?? null;
  }, [shell.activeNav, shell.uiModules]);

  return (
    <>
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
        onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
        uiModules={shell.uiModules}
      >
        {effectivePhase === 'boot' && (
          <BootScreen
            error={shell.error}
            daemonUrl={shell.url}
            onRetry={() => void shell.boot()}
            onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
          />
        )}

        {effectivePhase === 'sync' && (
          <BundleSyncScreen
            state={shell.bundleSync}
            onRetrySync={() => void shell.bridge.syncBundles()}
            onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
            onOpenBootstrap={() => setForceBootstrap(true)}
          />
        )}

        {effectivePhase === 'bootstrap' && (
          <EngineBootstrapScreen
            bridge={shell.bridge}
            bundles={shell.bundles}
            onInstalled={async () => {
              await shell.refreshBundles();
              setForceBootstrap(false);
            }}
            onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
          />
        )}

        {effectivePhase === 'ready' && (
          <div
            data-testid="host-ready-screen"
            style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column' }}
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
                overlayBlocked={Boolean(
                  lightboxImage || commandPaletteOpen || shell.daemonDialogOpen,
                )}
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
                  const found = shell.uiModules.find((m) => m.bundle === bundle && m.module === mod);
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
                onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
                themeSnapshot={themeSnapshot}
                isCompact={breakpoint === 'compact'}
                createSdkForModule={createSdkForModule}
                moduleContext={moduleContext}
                loadL1Module={loadL1Module}
              />
            )}

            {activeSidebarMod && (
              <ModuleMountView
                mod={activeSidebarMod}
                sdk={createSdkForModule(activeSidebarMod.module)}
                context={moduleContext}
                themeSnapshot={themeSnapshot}
                isCompact={breakpoint === 'compact'}
                subPath={activeSidebarMod.ui.routes.find((r) => r.placement === 'sidebar')?.path}
                loadL1Module={loadL1Module}
              />
            )}
          </div>
        )}
      </ResponsiveScaffold>

      <DaemonManager
        open={shell.daemonDialogOpen}
        onOpenChange={shell.setDaemonDialogOpen}
        currentRemoteUrl={shell.remoteUrl}
        daemons={shell.daemons}
        onSwitch={shell.switchDaemon}
        onForget={shell.forgetDaemon}
      />

      <CommandPalette
        open={commandPaletteOpen}
        onOpenChange={setCommandPaletteOpen}
        agents={shell.agents}
        uiModules={shell.uiModules}
        onSelectAgent={shell.selectAgent}
        onSelectNav={shell.setActiveNav}
        onChangeTheme={(theme) => void shell.setTheme(theme)}
        onOpenDaemonManager={() => shell.setDaemonDialogOpen(true)}
      />

      <ImageLightbox
        image={lightboxImage}
        onClose={() => setLightboxImage(null)}
      />
    </>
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
    <ToastProvider>
      <ShellInner bridge={bridge} loadL1Module={loadL1Module} />
    </ToastProvider>
  );
}

export default App;
