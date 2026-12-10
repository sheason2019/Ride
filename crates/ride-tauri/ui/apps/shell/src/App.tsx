import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { AnimatePresence, LazyMotion, MotionConfig, useIsPresent } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Sheet,
  SheetContent,
  SheetHeader,
  SheetTitle,
  ToastProvider,
  TooltipProvider,
  VIEW_SWITCH_TRANSITION,
  useToast,
} from '@ride/ui';

const loadMotionFeatures = () => import('./lib/motionFeatures').then((mod) => mod.default);
import {
  createHostModuleSdk,
  detectPlatform,
  type HostSlotAdapter,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
  type SandboxShortcutEvent,
  type SlotEntry,
} from '@ride/sdk';
import { CommandPalette } from './components/CommandPalette';
import { ImageLightbox, type LightboxImage } from './components/ImageLightbox';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { L2SandboxHost } from './microfrontends/L2SandboxHost';
import { collectSortedSlotEntries, ModuleSlotHost } from './microfrontends/ModuleSlotHost';
import {
  SandboxPoolContext,
  SandboxPoolManager,
  withEmbeddedInsets,
} from './microfrontends/SandboxPoolManager';
import { SettingsScreen, type SettingsTabId } from './modules/settings/SettingsScreen';
import { DaemonScreen } from './screens/DaemonScreen';
import { EmptyWorkspaceScreen } from './screens/EmptyWorkspaceScreen';
import type { HostBridge } from './state/hostBridge';
import {
  findActiveModuleRoute,
  makeModuleRouteKey,
  normalizeRoutePath,
  parseModuleNavKey,
  resolveAppRouteTarget,
} from './state/moduleRoutes';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { useTheme } from './state/useTheme';
import { useViewportInsets } from './state/useViewportInsets';

interface ActiveSlotDrawer {
  slotId: string;
  bundle?: string;
  module?: string;
  route?: string;
  params: Record<string, unknown>;
  title?: string;
}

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
  const breakpoint = useBreakpoint();
  const themeState = useTheme(shell.theme);
  const insets = useViewportInsets();
  const insetsRef = useRef(insets);
  insetsRef.current = insets;
  const [commandPaletteOpen, setCommandPaletteOpen] = useState(false);
  const [lightboxImage, setLightboxImage] = useState<LightboxImage | null>(null);
  const [activeSlotDrawer, setActiveSlotDrawer] = useState<ActiveSlotDrawer | null>(null);
  const [requestedSettingsTab, setRequestedSettingsTab] = useState<
    { tab: SettingsTabId; seq: number } | undefined
  >(undefined);
  const [moduleRouteParams, setModuleRouteParams] = useState<
    Record<string, { path: string; params: Record<string, unknown> }>
  >({});

  const showDaemonScreen = !shell.connectionReady || shell.daemonPageOpen;

  const openSettingsTab = useCallback(
    (tab: SettingsTabId) => {
      setRequestedSettingsTab((prev) => ({ tab, seq: (prev?.seq ?? 0) + 1 }));
      shell.setActiveNav('settings');
    },
    [shell],
  );

  const handleGlobalShortcut = useCallback(
    (e: Pick<SandboxShortcutEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey'>): boolean => {
      if (showDaemonScreen) return false;
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return false;
      const lower = e.key.toLowerCase();
      if (lower === 'k') {
        setCommandPaletteOpen((open) => !open);
        return true;
      }
      if (e.key === ',') {
        shell.setActiveNav('settings');
        return true;
      }
      if (lower === 'b') {
        void shell.toggleSidebar();
        return true;
      }
      return false;
    },
    [showDaemonScreen, shell],
  );

  useEffect(() => {
    if (showDaemonScreen) {
      setCommandPaletteOpen(false);
      setActiveSlotDrawer(null);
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
  }, [showDaemonScreen, handleGlobalShortcut]);

  useEffect(() => {
    const win = window as unknown as { __RIDE_HANDLE_BACK__?: () => boolean };
    win.__RIDE_HANDLE_BACK__ = () => {
      if (lightboxImage) {
        setLightboxImage(null);
        return true;
      }
      if (activeSlotDrawer) {
        setActiveSlotDrawer(null);
        return true;
      }
      if (commandPaletteOpen) {
        setCommandPaletteOpen(false);
        return true;
      }
      if (showDaemonScreen) {
        if (shell.canEnterWorkspace && shell.hasEnteredWorkspace) {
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
  }, [lightboxImage, activeSlotDrawer, commandPaletteOpen, showDaemonScreen, shell]);

  const themeSnapshot: RideThemeSnapshot = useMemo(
    () => ({
      mode: themeState.resolved,
      nativeVibrancy: themeState.nativeVibrancy,
      tokens: themeState.tokens,
    }),
    [themeState.resolved, themeState.nativeVibrancy, themeState.tokens],
  );

  const moduleContext: RideModuleContext = useMemo(
    () => ({
      daemonUrl: shell.url,
      daemonConnected: shell.connectionReady,
      moduleIdentity: { bundle: '', module: '' },
      routePath: '/',
      routeParams: {},
      theme: themeState.resolved,
      locale: i18n.language,
      nativeVibrancy: themeState.nativeVibrancy,
    }),
    [shell.url, shell.connectionReady, themeState.resolved, i18n.language, themeState.nativeVibrancy],
  );

  const platform = detectPlatform();
  const isMobile = platform === 'ios' || platform === 'android';
  const maxPool = isMobile ? 1 : breakpoint === 'compact' ? 2 : 5;

  const poolManagerRef = useRef<SandboxPoolManager | null>(null);
  if (!poolManagerRef.current) {
    poolManagerRef.current = new SandboxPoolManager(maxPool, {
      themeSnapshot: withEmbeddedInsets(themeSnapshot),
      locale: i18n.language,
      baseContext: moduleContext,
      platform,
    });
  }
  const poolManager = poolManagerRef.current;

  useEffect(() => {
    poolManager.setMaxSize(maxPool);
  }, [poolManager, maxPool]);

  useEffect(() => {
    poolManager.syncEnvironment({
      themeSnapshot: withEmbeddedInsets(themeSnapshot),
      locale: i18n.language,
      baseContext: moduleContext,
      platform,
    });
  }, [poolManager, themeSnapshot, i18n.language, moduleContext, platform]);

  useEffect(() => {
    poolManager.reconcileModules(shell.uiModules);
    setActiveSlotDrawer((prev) => {
      if (!prev || !prev.bundle || !prev.module) return prev;
      const stillPresent = shell.uiModules.some(
        (m) => m.bundle === prev.bundle && m.module === prev.module,
      );
      return stillPresent ? prev : null;
    });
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
    for (const bundleName of update.changed_bundles) {
      const mod = update.ui_modules.find((m) => m.bundle === bundleName);
      if (mod) {
        showToast(
          t('bundleHotReloadedNotice', { name: bundleName, version: mod.version }),
          'info',
        );
      } else {
        showToast(t('bundleDisabledNotice', { name: bundleName }), 'info');
      }
    }
  }, [shell.lastModulesUpdate, showToast, t]);

  const prevDaemonUrlRef = useRef(shell.url);
  useEffect(() => {
    if (prevDaemonUrlRef.current !== shell.url) {
      prevDaemonUrlRef.current = shell.url;
      poolManager.resetForDaemonSwitch();
      setModuleRouteParams({});
      setActiveSlotDrawer(null);
    }
  }, [poolManager, shell.url]);

  useEffect(() => {
    if (!shell.connectionReady) {
      poolManager.resetForDaemonSwitch();
      setActiveSlotDrawer(null);
    }
  }, [poolManager, shell.connectionReady]);

  useEffect(() => {
    return () => {
      poolManager.dispose();
    };
  }, [poolManager]);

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

  const slotAdapter: HostSlotAdapter = useMemo(
    () => ({
      list: async (slotId: string): Promise<SlotEntry[]> =>
        collectSortedSlotEntries(shell.uiModules, slotId).map(({ mod, slot, order }) => ({
          bundle: mod.bundle,
          module: mod.module,
          slot_id: slot.slot_id,
          title: slot.title,
          title_i18n: slot.title_i18n,
          icon: slot.icon,
          route: slot.route,
          order,
        })),
      open: async (opts) => {
        setActiveSlotDrawer({
          slotId: opts.slotId,
          bundle: opts.bundle,
          module: opts.module,
          route: opts.route,
          params: opts.params ?? {},
          title: opts.title,
        });
      },
      close: async (slotId) => {
        setActiveSlotDrawer((prev) => (!slotId || prev?.slotId === slotId ? null : prev));
      },
    }),
    [shell.uiModules],
  );

  const navigateModule = useCallback(
    async (
      bundle: string,
      mod: string,
      path = '/',
      params: Record<string, unknown> = {},
    ) => {
      const cleanPath = normalizeRoutePath(path);
      setModuleRouteParams((prev) => ({
        ...prev,
        [`${bundle}/${mod}`]: { path: cleanPath, params },
      }));
      const targetAppPath = `/m/${encodeURIComponent(bundle)}/${encodeURIComponent(mod)}${cleanPath === '/' ? '' : cleanPath}`;
      const resolved = resolveAppRouteTarget(
        targetAppPath,
        shell.sidebarRoutes,
        shell.settingsRoutes,
        shell.defaultNav,
      );
      shell.enterWorkspace();
      if (resolved?.kind === 'nav') {
        if (resolved.settingsTab) {
          openSettingsTab(resolved.settingsTab as SettingsTabId);
        } else {
          shell.setActiveNav(resolved.nav);
        }
        return;
      }
      const modExists = shell.uiModules.some((m) => m.bundle === bundle && m.module === mod);
      if (modExists) {
        shell.setActiveNav(makeModuleRouteKey(bundle, mod, cleanPath));
      }
    },
    [shell, openSettingsTab],
  );

  const createSdkForModule = useCallback(
    (
      moduleId: string,
      capabilities?: string[],
      bundleId = '',
      sharedContextTopics?: string[],
      routePath = '/',
      routeParams: Record<string, unknown> = {},
    ): RideModuleSdk =>
      createHostModuleSdk({
        moduleId,
        bundleId,
        capabilities,
        sharedContextTopics,
        moduleExtHttp: shell.bridge.moduleExtHttp,
        moduleRpc: shell.bridge.moduleRpc,
        moduleStreamSubscribe: shell.bridge.moduleStreamSubscribe,
        moduleStreamUnsubscribe: shell.bridge.moduleStreamUnsubscribe,
        slots: slotAdapter,
        media: {
          uploadPath: shell.bridge.uploadMediaPath,
          size: shell.bridge.mediaSize,
          streamInfo: shell.bridge.mediaStreamInfo,
        },
        storage:
          shell.bridge.moduleStorageGet &&
          shell.bridge.moduleStorageSet &&
          shell.bridge.moduleStorageRemove &&
          shell.bridge.moduleStorageKeys
            ? {
                get: shell.bridge.moduleStorageGet,
                set: shell.bridge.moduleStorageSet,
                remove: shell.bridge.moduleStorageRemove,
                keys: shell.bridge.moduleStorageKeys,
              }
            : undefined,
        topicBroker: poolManager.topicBroker,
        getContext: async () => ({
          ...latestContextRef.current,
          moduleIdentity: { bundle: bundleId, module: moduleId },
          routePath,
          routeParams,
        }),
        subscribeContext: (cb) => {
          const wrapped = (ctx: RideModuleContext) =>
            cb({
              ...ctx,
              moduleIdentity: { bundle: bundleId, module: moduleId },
              routePath,
              routeParams,
            });
          contextListenersRef.current.add(wrapped);
          return () => contextListenersRef.current.delete(wrapped);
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
        navigateModule,
        goBack: async () => {
          if (shell.connectionReady) {
            shell.enterWorkspace();
            shell.setActiveNav(shell.defaultNav);
          } else {
            shell.openDaemonPage();
          }
        },
        toast: (msg, sev) => showToast(msg, sev),
        pickFiles: shell.bridge.pickFiles,
        previewImage: async (src, alt) => {
          setLightboxImage({ src, alt });
        },
        getSafeAreaInsets: () => ({
          top: insetsRef.current.top,
          right: insetsRef.current.right,
          bottom: insetsRef.current.bottom,
          left: insetsRef.current.left,
        }),
        platform: detectPlatform(),
        locale: i18n.language,
      }),
    [shell, poolManager, slotAdapter, navigateModule, openSettingsTab, showToast, i18n.language],
  );

  const daemonLabel = shell.remoteUrl || t('daemonLocal');

  const activeModuleView = useMemo(() => {
    const sidebarMatch = findActiveModuleRoute(shell.activeNav, shell.sidebarRoutes);
    if (sidebarMatch) {
      const override = moduleRouteParams[`${sidebarMatch.bundle}/${sidebarMatch.module}`];
      return {
        mod: sidebarMatch.mod,
        subPath: override?.path ?? sidebarMatch.path,
        routeParams: override?.params ?? {},
      };
    }
    const parsed = parseModuleNavKey(shell.activeNav);
    if (!parsed) return null;
    const mod = shell.uiModules.find(
      (m) => m.bundle === parsed.bundle && m.module === parsed.module,
    );
    if (!mod) return null;
    const override = moduleRouteParams[`${mod.bundle}/${mod.module}`];
    return {
      mod,
      subPath: override?.path ?? parsed.path ?? '/',
      routeParams: override?.params ?? {},
    };
  }, [shell.activeNav, shell.sidebarRoutes, shell.uiModules, moduleRouteParams]);

  const activeSlotTarget = useMemo(() => {
    if (!activeSlotDrawer) return null;
    const entries = collectSortedSlotEntries(shell.uiModules, activeSlotDrawer.slotId);
    if (activeSlotDrawer.bundle && activeSlotDrawer.module) {
      const match = entries.find(
        (e) => e.mod.bundle === activeSlotDrawer.bundle && e.mod.module === activeSlotDrawer.module,
      );
      if (match) return match;
    }
    return entries[0] ?? null;
  }, [activeSlotDrawer, shell.uiModules]);

  const poolContextValue = useMemo(
    () => ({
      manager: poolManager,
      uiModules: shell.uiModules,
      createSdkForModule,
      moduleStreamSubscribe: shell.bridge.moduleStreamSubscribe,
      moduleStreamUnsubscribe: shell.bridge.moduleStreamUnsubscribe,
      slots: slotAdapter,
      media: {
        uploadPath: shell.bridge.uploadMediaPath,
        size: shell.bridge.mediaSize,
        streamInfo: shell.bridge.mediaStreamInfo,
      },
      onPreviewImage: (src: string, alt?: string) => setLightboxImage({ src, alt }),
      onShortcut: (shortcut: SandboxShortcutEvent) => {
        handleGlobalShortcut(shortcut);
      },
    }),
    [poolManager, shell.uiModules, shell.bridge, createSdkForModule, slotAdapter, handleGlobalShortcut],
  );

  return (
    <SandboxPoolContext.Provider value={poolContextValue}>
      <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
        <div aria-hidden="true" className="ride-ambient-canvas" />

        <AnimatePresence initial={false}>
          {showDaemonScreen ? (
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
            </TierLayer>
          ) : (
            <TierLayer key="tier-2-workspace">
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
                onOpenDaemonPage={shell.openDaemonPage}
                uiModules={shell.uiModules}
                onOpenCommandPalette={() => setCommandPaletteOpen(true)}
              >
                <div
                  data-testid="host-ready-screen"
                  className="flex min-h-0 flex-1 flex-col overflow-hidden"
                >
                  {shell.activeNav === 'empty' && (
                    <EmptyWorkspaceScreen
                      daemonLabel={daemonLabel}
                      bridge={shell.bridge}
                      catalog={shell.bundleCatalog.catalog}
                      aliases={shell.bundleCatalog.aliases}
                      onRefreshBundles={shell.refreshBundles}
                      onManageBundles={() => openSettingsTab('bundles')}
                      onOpenDaemonPage={shell.openDaemonPage}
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
                      bundleAliases={shell.bundleCatalog.aliases}
                      uiModules={shell.uiModules}
                      onRefreshBundles={shell.refreshBundles}
                      daemonUrl={shell.url}
                      remoteUrl={shell.remoteUrl}
                      onOpenDaemonPage={shell.openDaemonPage}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      createSdkForModule={createSdkForModule}
                      moduleContext={moduleContext}
                      requestedTab={requestedSettingsTab?.tab}
                    />
                  )}

                  <div
                    className={
                      activeModuleView
                        ? 'flex min-h-0 flex-1 flex-col overflow-hidden'
                        : 'hidden'
                    }
                  >
                    <L2SandboxHost
                      scope="main"
                      mod={activeModuleView?.mod ?? null}
                      sdk={
                        activeModuleView
                          ? createSdkForModule(
                              activeModuleView.mod.module,
                              activeModuleView.mod.ui.capabilities,
                              activeModuleView.mod.bundle,
                              activeModuleView.mod.ui.shared_context_topics,
                              activeModuleView.subPath,
                              activeModuleView.routeParams,
                            )
                          : undefined
                      }
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      subPath={activeModuleView?.subPath ?? '/'}
                      routeParams={activeModuleView?.routeParams ?? {}}
                    />
                  </div>
                </div>
              </ResponsiveScaffold>
            </TierLayer>
          )}
        </AnimatePresence>

        {!showDaemonScreen && (
          <>
            <CommandPalette
              open={commandPaletteOpen}
              onOpenChange={setCommandPaletteOpen}
              uiModules={shell.uiModules}
              onSelectNav={shell.setActiveNav}
              onSelectSettingsTab={openSettingsTab}
              onChangeTheme={(theme) => void shell.setTheme(theme)}
              onOpenDaemonPage={shell.openDaemonPage}
            />

            <Sheet
              open={Boolean(activeSlotDrawer)}
              onOpenChange={(open) => {
                if (!open) setActiveSlotDrawer(null);
              }}
            >
              <SheetContent
                side={breakpoint === 'compact' ? 'bottom' : 'right'}
                className={
                  breakpoint === 'compact'
                    ? 'flex h-[min(75dvh,560px)] w-full flex-col gap-3 overflow-hidden'
                    : 'flex w-full flex-col gap-3 sm:max-w-[460px]'
                }
              >
                <SheetHeader>
                  <SheetTitle>
                    {activeSlotDrawer?.title ??
                      activeSlotTarget?.slot.title ??
                      activeSlotDrawer?.slotId ??
                      ''}
                  </SheetTitle>
                </SheetHeader>
                {activeSlotDrawer && activeSlotTarget ? (
                  <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
                    <L2SandboxHost
                      scope={`slot-drawer:${activeSlotDrawer.slotId}`}
                      mod={activeSlotTarget.mod}
                      sdk={createSdkForModule(
                        activeSlotTarget.mod.module,
                        activeSlotTarget.mod.ui.capabilities,
                        activeSlotTarget.mod.bundle,
                        activeSlotTarget.mod.ui.shared_context_topics,
                        activeSlotDrawer.route ?? activeSlotTarget.slot.route,
                        activeSlotDrawer.params,
                      )}
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      subPath={activeSlotDrawer.route ?? activeSlotTarget.slot.route}
                      routeParams={activeSlotDrawer.params}
                    />
                  </div>
                ) : activeSlotDrawer ? (
                  <div className="min-h-0 flex-1 overflow-y-auto">
                    <ModuleSlotHost
                      slotId={activeSlotDrawer.slotId}
                      slotParams={activeSlotDrawer.params}
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                    />
                  </div>
                ) : null}
              </SheetContent>
            </Sheet>

            <ImageLightbox image={lightboxImage} onClose={() => setLightboxImage(null)} />
          </>
        )}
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
            <ShellInner bridge={bridge} />
          </ToastProvider>
        </TooltipProvider>
      </LazyMotion>
    </MotionConfig>
  );
}

export default App;
