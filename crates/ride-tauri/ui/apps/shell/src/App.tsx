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
  type TopBarDeclaration,
} from '@ride/sdk';
import { CommandPalette } from './components/CommandPalette';
import { ImageLightbox, type LightboxImage } from './components/ImageLightbox';
import { ViewLayer } from './components/ViewLayer';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { L2SandboxHost } from './microfrontends/L2SandboxHost';
import { collectSortedSlotEntries, ModuleSlotHost } from './microfrontends/ModuleSlotHost';
import { SandboxPoolContext, SandboxPoolManager } from './microfrontends/SandboxPoolManager';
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
import { installRideBackHandler, useBackHandler } from './state/backStack';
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
      onAnimationComplete={() => {
        window.dispatchEvent(new Event('ride:layout-rect-settled'));
      }}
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
  // `seq` increments on every request so re-asking for the tab already
  // showing (bundles -> general -> bundles via a toast) still retriggers
  // the settings screen; a bare tab id would compare equal and not fire.
  const [requestedSettingsTab, setRequestedSettingsTab] = useState<
    { tab: SettingsTabId; seq: number } | undefined
  >(undefined);
  const [moduleRouteParams, setModuleRouteParams] = useState<
    Record<string, { path: string; params: Record<string, unknown> }>
  >({});
  const [chromeTopPx, setChromeTopPx] = useState(72);
  const handleChromeTopChange = useCallback((px: number) => {
    setChromeTopPx((prev) => (prev === px ? prev : px));
  }, []);
  // Per-slot top-bar declarations: keep-alive guest iframes are not
  // remounted on return, so their setTopBar effect does not re-fire.
  // Switching nav must therefore never clear another slot's declaration;
  // entries drop only on explicit setTopBar(null), slot disposal, or
  // daemon reset below.
  const [topBarDecls, setTopBarDecls] = useState<Record<string, TopBarDeclaration | null>>({});
  const topActionListenersRef = useRef(new Map<string, Set<(actionId: string) => void>>());
  const activeTopBarIdentityRef = useRef('');

  const showDaemonScreen = !shell.connectionReady || shell.daemonPageOpen;

  const openSettingsTab = useCallback(
    (tab: SettingsTabId) => {
      setRequestedSettingsTab((prev) => ({ tab, seq: (prev?.seq ?? 0) + 1 }));
      shell.setActiveNav('settings');
    },
    [shell],
  );

  const pendingBundleCount = useMemo(
    () => shell.bundles.filter((b) => !b.enabled && b.pending.length > 0).length,
    [shell.bundles],
  );

  // A bundle an agent published with dangerous permissions lands pending:
  // toast once when it first appears (or its pending set changes), with a
  // button straight to the approval list. The first loaded listing is the
  // baseline — bundles pending since before this shell loaded must not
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
    const pending = shell.bundles.filter((b) => !b.enabled && b.pending.length > 0);
    const signature = (b: (typeof pending)[number]) => `${b.version}:${b.pending.join(',')}`;
    let seen = seenPendingBundlesRef.current;
    if (seen === null) {
      seen = new Map(pending.map((b) => [b.name, signature(b)]));
      seenPendingBundlesRef.current = seen;
      return;
    }
    for (const bundle of pending) {
      const sig = signature(bundle);
      if (seen.get(bundle.name) !== sig) {
        seen.set(bundle.name, sig);
        showToast(t('bundlePendingApprovalNotice', { name: bundle.name }), 'warning', {
          label: t('bundleReviewAction'),
          onClick: () => openSettingsTab('bundles'),
        });
      }
    }
    for (const name of [...seen.keys()]) {
      if (!pending.some((b) => b.name === name)) seen.delete(name);
    }
  }, [shell.bundles, shell.bundlesLoaded, shell.url, showToast, t, openSettingsTab]);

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

  useEffect(() => installRideBackHandler(), []);

  useBackHandler(
    () => {
      setActiveSlotDrawer(null);
      return true;
    },
    activeSlotDrawer !== null,
  );

  // Bottom of the back stack: unwind workspace nav to its default route, then
  // back to the daemon page. At the daemon list root this returns false so
  // the native side backgrounds the app instead.
  useBackHandler(() => {
    if (showDaemonScreen) {
      return false;
    }
    if (shell.activeNav !== shell.defaultNav) {
      shell.setActiveNav(shell.defaultNav);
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
      tokens: themeState.tokens,
    }),
    [themeState.resolved, themeState.nativeVibrancy, themeState.glassTier, themeState.tokens],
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
      glassTier: themeState.glassTier,
    }),
    [
      shell.url,
      shell.connectionReady,
      themeState.resolved,
      i18n.language,
      themeState.nativeVibrancy,
      themeState.glassTier,
    ],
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
      chromeTop: chromeTopPx,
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
      chromeTop: chromeTopPx,
    });
  }, [poolManager, themeSnapshot, i18n.language, moduleContext, platform, chromeTopPx]);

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
      setTopBarDecls({});
    }
  }, [poolManager, shell.url]);

  useEffect(() => {
    if (!shell.connectionReady) {
      poolManager.resetForDaemonSwitch();
      setActiveSlotDrawer(null);
      setTopBarDecls({});
    }
  }, [poolManager, shell.connectionReady]);

  useEffect(() => {
    return () => {
      poolManager.dispose();
    };
  }, [poolManager]);

  // A declaration lives and dies with its slot: hot reload, reconcile
  // replacement, eviction, or an iframe reload clears that slot's entry
  // at once instead of leaving a stale title/FAB whose clicks go nowhere.
  // Nav switches do NOT clear entries — keep-alive slots are not
  // remounted on return, so their setTopBar effect never re-fires.
  useEffect(
    () =>
      poolManager.onSlotDisposed((slot) => {
        const identity = `${slot.mod.bundle}/${slot.mod.module}/${slot.scope}`;
        setTopBarDecls((prev) => {
          if (!(identity in prev)) return prev;
          const next = { ...prev };
          delete next[identity];
          return next;
        });
      }),
    [poolManager],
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
      scope = 'main',
    ): RideModuleSdk =>
      createHostModuleSdk({
        moduleId,
        bundleId,
        scope,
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
        getKeyboardHeight: () => insetsRef.current.ime,
        setTopBar: (decl) => {
          setTopBarDecls((prev) => ({ ...prev, [`${bundleId}/${moduleId}/${scope}`]: decl }));
        },
        registerTopActionHandler: (cb) => {
          const identity = `${bundleId}/${moduleId}/${scope}`;
          let listeners = topActionListenersRef.current.get(identity);
          if (!listeners) {
            listeners = new Set();
            topActionListenersRef.current.set(identity, listeners);
          }
          listeners.add(cb);
          return () => {
            listeners.delete(cb);
          };
        },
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

  const activeTopBarIdentity = activeModuleView
    ? `${activeModuleView.mod.bundle}/${activeModuleView.mod.module}/main`
    : '';
  useEffect(() => {
    activeTopBarIdentityRef.current = activeTopBarIdentity;
  }, [activeTopBarIdentity]);

  const dispatchTopAction = useCallback(
    (actionId: string) => {
      const identity = activeTopBarIdentityRef.current;
      if (!identity) return;
      const [bundle, moduleName] = identity.split('/');
      const slots = poolManager
        .getSlots()
        .filter((s) => s.mod.bundle === bundle && s.mod.module === moduleName);
      const slot = slots.find((s) => s.scope === 'main');
      const listeners = topActionListenersRef.current.get(identity);
      if (!slot && !listeners?.size) {
        // The declaring guest is gone; drop its stale declaration.
        setTopBarDecls((prev) => {
          if (!(identity in prev)) return prev;
          const next = { ...prev };
          delete next[identity];
          return next;
        });
        return;
      }
      slot?.channel?.pushTopAction(actionId);
      listeners?.forEach((cb) => cb(actionId));
    },
    [poolManager],
  );

  const activeTopBarDecl =
    activeTopBarIdentity ? (topBarDecls[activeTopBarIdentity] ?? null) : null;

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
                topBar={activeTopBarDecl}
                onTopAction={dispatchTopAction}
                onChromeTopChange={handleChromeTopChange}
                daemonLabel={daemonLabel}
                daemonReady={shell.ready}
                connectionReady={shell.connectionReady}
                onOpenDaemonPage={shell.openDaemonPage}
                uiModules={shell.uiModules}
                pendingBundleCount={pendingBundleCount}
                onOpenCommandPalette={() => setCommandPaletteOpen(true)}
              >
                <div
                  data-testid="host-ready-screen"
                  className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
                >
                  <ViewLayer active={shell.activeNav === 'empty'} testId="tier-page-empty">
                    <EmptyWorkspaceScreen
                      daemonLabel={daemonLabel}
                      bridge={shell.bridge}
                      catalog={shell.bundleCatalog.catalog}
                      aliases={shell.bundleCatalog.aliases}
                      onRefreshBundles={shell.refreshBundles}
                      onManageBundles={() => openSettingsTab('bundles')}
                      onOpenDaemonPage={shell.openDaemonPage}
                    />
                  </ViewLayer>

                  <ViewLayer active={shell.activeNav === 'settings'} testId="tier-page-settings">
                    <SettingsScreen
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
                      chromeTopPx={chromeTopPx}
                      createSdkForModule={createSdkForModule}
                      moduleContext={moduleContext}
                      requestedTab={requestedSettingsTab}
                    />
                  </ViewLayer>

                  <ViewLayer active={Boolean(activeModuleView)} testId="tier-page-module">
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
                              'main',
                            )
                          : undefined
                      }
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      chromeTopPx={chromeTopPx}
                      subPath={activeModuleView?.subPath ?? '/'}
                      routeParams={activeModuleView?.routeParams ?? {}}
                    />
                  </ViewLayer>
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
                        `slot-drawer:${activeSlotDrawer.slotId}`,
                      )}
                      context={moduleContext}
                      themeSnapshot={themeSnapshot}
                      isCompact={breakpoint === 'compact'}
                      chromeTopPx={chromeTopPx}
                      subPath={activeSlotDrawer.route ?? activeSlotTarget.slot.route}
                      routeParams={activeSlotDrawer.params}
                    />
                  </div>
                ) : activeSlotDrawer ? (
                  <div className="min-h-0 flex-1 overflow-x-clip overflow-y-auto">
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
