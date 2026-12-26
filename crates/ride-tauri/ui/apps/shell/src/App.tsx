import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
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
  type NavigationEntryItem,
  type NavigationStateSnapshot,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { ModuleFrame, type ModuleFrameHostActions } from './components/ModuleFrame';
import { PermissionApprovalDialog } from './components/PermissionApprovalDialog';
import {
  DesktopWindowChromeOverlay,
  useDesktopWindowChrome,
} from './layout/DesktopWindowChrome';
import { ResponsiveScaffold } from './layout/ResponsiveScaffold';
import { CentralScreen } from './screens/CentralScreen';
import { NotFoundScreen } from './screens/NotFoundScreen';
import { resolveModuleEntryUrl } from './state/hostApi';
import type { HostBridge } from './state/hostBridge';
import { resolveUiModuleTitle, type SyncedUiModule } from './state/hostTypes';
import {
  makeModuleAppPath,
  normalizeRoutePath,
  parseWorkspaceLocation,
  resolveAppRouteTarget,
  safeDecodeUriComponent,
} from './state/moduleRoutes';
import { installRideBackHandler, useBackHandler } from './state/backStack';
import { useBreakpoint } from './state/useBreakpoint';
import { useHostShell } from './state/useHostShell';
import { hasPendingApprovals } from './state/useModuleManager';
import { useTheme } from './state/useTheme';
import { useViewportInsets } from './state/useViewportInsets';

interface StackedWorkspaceFrame {
  key: string;
  mod: SyncedUiModule;
  subPath: string;
  appPath: string;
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
  const location = useLocation();
  const navigate = useNavigate();
  const breakpoint = useBreakpoint();
  const themeState = useTheme(shell.theme);
  useViewportInsets();
  const desktopChrome = useDesktopWindowChrome();
  const windowChromeTopPx = desktopChrome.windowChromeTopPx;

  const [pushedStack, setPushedStack] = useState<StackedWorkspaceFrame[]>([]);
  const stackSeqRef = useRef(0);

  const routeBaseModule = useMemo(() => {
    if (!shell.connectionReady) return null;
    const loc = shell.workspaceLoc;
    if (!loc) return null;
    return shell.uiModules.find((m) => m.id === loc.moduleId) ?? null;
  }, [shell.connectionReady, shell.workspaceLoc, shell.uiModules]);

  const baseFrame = useMemo<StackedWorkspaceFrame | null>(() => {
    if (!routeBaseModule || !shell.workspaceLoc) return null;
    return {
      key: 'base',
      mod: routeBaseModule,
      subPath: shell.workspaceLoc.subPath,
      appPath: makeModuleAppPath(shell.workspaceLoc.moduleId, shell.workspaceLoc.subPath),
    };
  }, [routeBaseModule, shell.workspaceLoc]);

  const workspaceFrames = useMemo<StackedWorkspaceFrame[]>(() => {
    if (!baseFrame) return [];
    if (pushedStack.length === 0) return [baseFrame];
    const refreshed = pushedStack.map((frame) => {
      const live = shell.uiModules.find((m) => m.id === frame.mod.id);
      return live ? { ...frame, mod: live } : frame;
    });
    return [baseFrame, ...refreshed];
  }, [baseFrame, pushedStack, shell.uiModules]);

  const topFrame = workspaceFrames.length > 0
    ? workspaceFrames[workspaceFrames.length - 1]
    : null;
  const activeModule = topFrame?.mod ?? null;
  const currentAppPath = `${location.pathname}${location.search}`;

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
      return routeBaseModule ? 'workspace' : 'not-found';
    }
    return 'not-found';
  }, [location.pathname, shell.modules, shell.workspaceLoc, routeBaseModule]);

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

  const clearWorkspaceStack = useCallback(() => {
    setPushedStack([]);
  }, []);

  const popWorkspaceStack = useCallback((): boolean => {
    if (pushedStack.length === 0) return false;
    setPushedStack((prev) => prev.slice(0, -1));
    return true;
  }, [pushedStack.length]);

  const pushedStackRef = useRef(pushedStack);
  pushedStackRef.current = pushedStack;
  const lastStackUpdateSeqRef = useRef(0);

  useEffect(() => {
    if (!shell.connectionReady || viewKind !== 'workspace') {
      clearWorkspaceStack();
    }
  }, [shell.connectionReady, viewKind, clearWorkspaceStack]);

  useEffect(() => {
    clearWorkspaceStack();
  }, [shell.url, currentAppPath, clearWorkspaceStack]);

  useEffect(() => {
    const update = shell.lastModulesUpdate;
    if (!update || update.seq <= lastStackUpdateSeqRef.current) return;
    lastStackUpdateSeqRef.current = update.seq;
    const currentStack = pushedStackRef.current;
    if (currentStack.length === 0) return;
    const changedSet = new Set(update.changed_modules);
    const affectedIds = [...new Set(currentStack.map((f) => f.mod.id))].filter((id) =>
      changedSet.has(id),
    );
    if (affectedIds.length === 0) return;
    let cancelled = false;
    void (async () => {
      type StackSyncOutcome = { kind: 'update'; mod: SyncedUiModule } | { kind: 'remove' };
      const outcomes = new Map<string, StackSyncOutcome>();
      for (const id of affectedIds) {
        const entryHit = update.ui_modules.find((m) => m.id === id) ?? null;
        if (entryHit) {
          outcomes.set(id, { kind: 'update', mod: entryHit });
        } else if (shell.bridge.moduleWebTarget) {
          try {
            const target = await shell.bridge.moduleWebTarget(id);
            outcomes.set(id, target ? { kind: 'update', mod: target } : { kind: 'remove' });
          } catch (err) {
            console.error(`failed to refresh stacked module target \`${id}\`:`, err);
          }
        } else {
          outcomes.set(id, { kind: 'remove' });
        }
      }
      if (cancelled || outcomes.size === 0) return;
      setPushedStack((prev) => {
        let changed = false;
        const next: StackedWorkspaceFrame[] = [];
        for (const frame of prev) {
          const outcome = outcomes.get(frame.mod.id);
          if (!outcome) {
            next.push(frame);
            continue;
          }
          if (outcome.kind === 'remove') {
            changed = true;
            continue;
          }
          const cur = frame.mod;
          const upd = outcome.mod;
          if (
            cur.version === upd.version &&
            cur.ui_sha256 === upd.ui_sha256 &&
            cur.origin_url === upd.origin_url &&
            cur.host_role === upd.host_role &&
            cur.storage_key === upd.storage_key
          ) {
            next.push(frame);
          } else {
            changed = true;
            next.push({ ...frame, mod: upd });
          }
        }
        return changed ? next : prev;
      });
    })();
    return () => {
      cancelled = true;
    };
  }, [shell.lastModulesUpdate, shell.bridge]);

  const handleGlobalShortcut = useCallback(
    (e: Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'altKey'>): boolean => {
      if (viewKind !== 'workspace') return false;
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return false;
      if (e.key === ',') {
        clearWorkspaceStack();
        shell.openCentralPage(true);
        return true;
      }
      return false;
    },
    [viewKind, shell, clearWorkspaceStack],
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

  // Bottom of the back stack: pop pushed stacked routes first, then leave
  // workspace back to the central page. At CentralScreen or NotFoundScreen
  // this yields to their own registered handlers.
  useBackHandler(() => {
    if (viewKind !== 'workspace') {
      return false;
    }
    if (popWorkspaceStack()) {
      return true;
    }
    shell.openCentralPage(true);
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
    const entries: NavigationEntryItem[] = shell.uiModules.map((mod) => ({
      moduleId: mod.id,
      appPath: makeModuleAppPath(mod.id, '/'),
      label: resolveUiModuleTitle(mod, i18n.language),
      hostRole: mod.host_role,
    }));
    return {
      entries,
      activeAppPath: topFrame?.appPath ?? currentAppPath,
      activeModuleId: activeModule?.id ?? null,
      centralLabel,
      centralReady: shell.ready,
      connectionReady: shell.connectionReady,
      pendingModuleCount,
    };
  }, [
    shell.uiModules,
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
      navigateApp: async (targetRoute, options) => {
        const resolved = resolveAppRouteTarget(targetRoute);
        if (!resolved) {
          clearWorkspaceStack();
          navigate(normalizeRoutePath(targetRoute));
          return;
        }
        if (resolved.kind === 'central') {
          clearWorkspaceStack();
          shell.openCentralPage(Boolean(resolved.openDetail), resolved.moduleId);
          return;
        }
        if (options?.push) {
          const qIdx = resolved.appPath.indexOf('?');
          const pathPart = qIdx < 0 ? resolved.appPath : resolved.appPath.slice(0, qIdx);
          const searchPart = qIdx < 0 ? '' : resolved.appPath.slice(qIdx);
          const parsed = parseWorkspaceLocation(pathPart, searchPart);
          if (!parsed) {
            throw new Error(`Invalid module route: ${targetRoute}`);
          }
          const targetMod =
            shell.uiModules.find((m) => m.id === parsed.moduleId) ??
            (await shell.bridge.moduleWebTarget?.(parsed.moduleId)) ??
            null;
          if (!targetMod) {
            throw new Error(`Module is not available: ${parsed.moduleId}`);
          }
          if (!resolveModuleEntryUrl(targetMod, undefined, parsed.subPath, shell.url)) {
            throw new Error(`Invalid module route: ${targetRoute}`);
          }
          if (baseFrame) {
            const nextFrame: StackedWorkspaceFrame = {
              key: `stack-${++stackSeqRef.current}`,
              mod: targetMod,
              subPath: parsed.subPath,
              appPath: resolved.appPath,
            };
            setPushedStack((prev) => [...prev, nextFrame]);
            return;
          }
        }
        clearWorkspaceStack();
        navigate(resolved.appPath);
      },
      goBack: async () => {
        if (popWorkspaceStack()) {
          return;
        }
        shell.openCentralPage(true);
      },
      setTheme: shell.setTheme,
      setLocale: shell.setLocale,
    }),
    [shell, navigate, baseFrame, clearWorkspaceStack, popWorkspaceStack],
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
              url={shell.url}
              remoteUrl={shell.remoteUrl}
              centrals={shell.centrals}
              modules={shell.modules}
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
              onOpenEntry={shell.openEntry}
            />
          </TierLayer>
        ) : viewKind === 'not-found' ? (
          <TierLayer key="tier-not-found">
            <NotFoundScreen
              currentPath={currentAppPath}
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
                {workspaceFrames.map((frame, index) => {
                  const isTop = index === workspaceFrames.length - 1;
                  return (
                    <ViewLayer
                      key={frame.key}
                      active={isTop}
                      testId={index === 0 ? 'tier-page-module' : `tier-page-module-${frame.key}`}
                    >
                      <ModuleFrame
                        mod={frame.mod}
                        subPath={frame.subPath}
                        active={isTop}
                        host={hostActions}
                        themeSnapshot={themeSnapshot}
                        locale={i18n.language}
                        navigationState={navigationState}
                        preferences={shellPreferences}
                        windowChromeTopPx={windowChromeTopPx}
                        allowedCentralUrl={shell.url}
                      />
                    </ViewLayer>
                  );
                })}
              </div>
            </ResponsiveScaffold>
          </TierLayer>
        )}
      </AnimatePresence>

      <PermissionApprovalDialog
        pending={shell.pendingPermissions}
        onResolve={shell.resolvePermission}
      />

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
