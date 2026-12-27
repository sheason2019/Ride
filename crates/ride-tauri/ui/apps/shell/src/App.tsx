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
import { ModuleFrame, type ModuleFrameHostActions } from './components/ModuleFrame';
import { PermissionApprovalDialog } from './components/PermissionApprovalDialog';
import {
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

const PUSHED_STACK_STORAGE_KEY = 'ride.workspace.pushedStack';

interface PersistedPushedStack {
  url: string;
  baseAppPath: string;
  frames: Array<{ moduleId: string; subPath: string; appPath: string }>;
}

function readPersistedStack(): PersistedPushedStack | null {
  try {
    if (typeof sessionStorage === 'undefined') return null;
    const raw = sessionStorage.getItem(PUSHED_STACK_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<PersistedPushedStack>;
    if (
      typeof parsed.url !== 'string' ||
      typeof parsed.baseAppPath !== 'string' ||
      !Array.isArray(parsed.frames)
    ) {
      return null;
    }
    const frames = parsed.frames.filter(
      (f): f is { moduleId: string; subPath: string; appPath: string } =>
        Boolean(
          f &&
            typeof f.moduleId === 'string' &&
            typeof f.subPath === 'string' &&
            typeof f.appPath === 'string',
        ),
    );
    return { url: parsed.url, baseAppPath: parsed.baseAppPath, frames };
  } catch {
    return null;
  }
}

function writePersistedStack(
  url: string,
  baseAppPath: string,
  stack: StackedWorkspaceFrame[],
): void {
  try {
    if (typeof sessionStorage === 'undefined') return;
    const payload: PersistedPushedStack = {
      url,
      baseAppPath,
      frames: stack.map((frame) => ({
        moduleId: frame.mod.id,
        subPath: frame.subPath,
        appPath: frame.appPath,
      })),
    };
    sessionStorage.setItem(PUSHED_STACK_STORAGE_KEY, JSON.stringify(payload));
  } catch {
    // ignore storage errors in restricted contexts
  }
}

function clearPersistedStack(): void {
  try {
    if (typeof sessionStorage === 'undefined') return;
    sessionStorage.removeItem(PUSHED_STACK_STORAGE_KEY);
  } catch {
    // ignore storage errors in restricted contexts
  }
}

function parseAppPathLocation(appPath: string) {
  const qIdx = appPath.indexOf('?');
  const pathPart = qIdx < 0 ? appPath : appPath.slice(0, qIdx);
  const searchPart = qIdx < 0 ? '' : appPath.slice(qIdx);
  return parseWorkspaceLocation(pathPart, searchPart);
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

function hasOwnModuleTitle(mod: Pick<SyncedUiModule, 'title' | 'title_i18n'>): boolean {
  return (
    Boolean(mod.title?.trim()) ||
    Boolean(mod.title_i18n && Object.keys(mod.title_i18n).length > 0)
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

  const [pushedStack, setPushedStack] = useState<StackedWorkspaceFrame[]>([]);
  const stackSeqRef = useRef(0);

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
  const canLookupWebTarget = Boolean(
    targetContextKey && !entryBaseModule && shell.bridge.moduleWebTarget,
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

  const matchingWebTarget =
    targetContextKey && webTargetState?.contextKey === targetContextKey
      ? webTargetState
      : null;
  const routeBaseModule = entryBaseModule ?? matchingWebTarget?.mod ?? null;
  const resolvingBaseModule =
    canLookupWebTarget && !entryBaseModule && !matchingWebTarget?.resolved;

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
  const prevWorkspaceKeyRef = useRef<string | null>(null);
  const hydratedWorkspaceKeyRef = useRef<string | null>(null);
  const workspaceKey = shell.url && shell.workspaceLoc ? `${shell.url}::${currentAppPath}` : null;

  useEffect(() => {
    if (!shell.workspaceLoc || (!shell.ready && !shell.booting)) {
      prevWorkspaceKeyRef.current = null;
      hydratedWorkspaceKeyRef.current = null;
      clearWorkspaceStack();
      clearPersistedStack();
      return;
    }
    if (!workspaceKey) return;
    if (prevWorkspaceKeyRef.current && prevWorkspaceKeyRef.current !== workspaceKey) {
      hydratedWorkspaceKeyRef.current = null;
      clearWorkspaceStack();
      clearPersistedStack();
    }
    prevWorkspaceKeyRef.current = workspaceKey;
  }, [shell.workspaceLoc, shell.ready, shell.booting, workspaceKey, clearWorkspaceStack]);

  useEffect(() => {
    if (!baseFrame || !shell.url || !workspaceKey) return;
    if (hydratedWorkspaceKeyRef.current === workspaceKey) return;
    if (pushedStackRef.current.length > 0) {
      hydratedWorkspaceKeyRef.current = workspaceKey;
      return;
    }
    const saved = readPersistedStack();
    if (
      !saved ||
      saved.url !== shell.url ||
      saved.baseAppPath !== baseFrame.appPath ||
      saved.frames.length === 0
    ) {
      hydratedWorkspaceKeyRef.current = workspaceKey;
      return;
    }
    let cancelled = false;
    void (async () => {
      const restored: StackedWorkspaceFrame[] = [];
      for (const item of saved.frames) {
        const targetMod =
          shell.uiModules.find((m) => m.id === item.moduleId) ??
          (await shell.bridge.moduleWebTarget?.(item.moduleId).catch(() => null)) ??
          null;
        if (!targetMod) continue;
        if (!resolveModuleEntryUrl(targetMod, undefined, item.subPath, shell.url)) continue;
        restored.push({
          key: `stack-${++stackSeqRef.current}`,
          mod: targetMod,
          subPath: item.subPath,
          appPath: item.appPath,
        });
      }
      if (cancelled) return;
      hydratedWorkspaceKeyRef.current = workspaceKey;
      if (restored.length > 0 && pushedStackRef.current.length === 0) {
        setPushedStack(restored);
      } else if (restored.length === 0) {
        clearPersistedStack();
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [baseFrame, shell.url, shell.uiModules, shell.bridge, workspaceKey]);

  useEffect(() => {
    if (!baseFrame || !shell.url || !workspaceKey) return;
    if (hydratedWorkspaceKeyRef.current !== workspaceKey) return;
    if (pushedStack.length > 0) {
      writePersistedStack(shell.url, baseFrame.appPath, pushedStack);
    } else {
      clearPersistedStack();
    }
  }, [baseFrame, shell.url, workspaceKey, pushedStack]);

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

  // Bottom of the back stack: pop pushed stacked routes first. In a dedicated
  // Android entry window, returning false yields back to the native
  // EntryHostActivity so it moves the sub-app task to back instead of switching
  // to CentralScreen inside the sub-app process.
  useBackHandler(() => {
    if (viewKind !== 'workspace') {
      return false;
    }
    if (popWorkspaceStack()) {
      return true;
    }
    if (dedicatedEntry) {
      return false;
    }
    shell.openCentralPage(true);
    return true;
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
      clearWorkspaceStack();
      navigate(makeModuleAppPath(moduleId, subPath), { replace: true });
    };
    return () => {
      delete win.__rideOnEntryNavigate;
    };
  }, [dedicatedEntry, clearWorkspaceStack, navigate]);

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
    if (update.reason !== 'hot_reload') return;
    if (update.warning) {
      showToast(t('moduleHotReloadWarning', { message: update.warning }), 'warning');
      return;
    }
    for (const modId of update.changed_modules) {
      const uiMod = update.ui_modules.find((m) => m.id === modId);
      const stackedMod = pushedStackRef.current.find((f) => f.mod.id === modId)?.mod;
      const modView = shell.modules.find((m) => m.id === modId);
      if (uiMod || stackedMod || (modView && modView.enabled)) {
        showToast(
          t('moduleHotReloadedNotice', {
            name: modId,
            version: uiMod?.version ?? stackedMod?.version ?? modView?.version ?? '',
          }),
          'info',
        );
      } else {
        showToast(t('moduleDisabledNotice', { name: modId }), 'info');
      }
    }
  }, [shell.lastModulesUpdate, shell.modules, showToast, t]);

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
          if (dedicatedEntry) {
            const targetCentralPath = resolved.moduleId
              ? `/central/modules/${encodeURIComponent(resolved.moduleId)}`
              : resolved.openDetail
                ? '/central/detail'
                : '/central';
            focusAndroidMainActivity(targetCentralPath);
            return;
          }
          clearWorkspaceStack();
          shell.openCentralPage(Boolean(resolved.openDetail), resolved.moduleId);
          return;
        }
        if (options?.push) {
          const parsed = parseAppPathLocation(resolved.appPath);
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
          const windowTitle =
            options.title?.trim() ||
            (hasOwnModuleTitle(targetMod)
              ? resolveUiModuleTitle(targetMod, i18n.language)
              : parsed.moduleId);
          if (!baseFrame || parsed.moduleId !== baseFrame.mod.id) {
            const opened = await shell.bridge.openEntryWindow?.({
              centralKey: shell.remoteUrl,
              moduleId: parsed.moduleId,
              subPath: parsed.subPath,
              title: windowTitle,
            });
            if (opened) {
              return;
            }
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
        if (dedicatedEntry) {
          const parsed = parseAppPathLocation(resolved.appPath);
          if (parsed && parsed.moduleId !== dedicatedEntry.moduleId) {
            const targetMod =
              shell.uiModules.find((m) => m.id === parsed.moduleId) ??
              (await shell.bridge.moduleWebTarget?.(parsed.moduleId)) ??
              null;
            const windowTitle =
              options?.title?.trim() ||
              (targetMod && hasOwnModuleTitle(targetMod)
                ? resolveUiModuleTitle(targetMod, i18n.language)
                : parsed.moduleId);
            const opened = await shell.bridge.openEntryWindow?.({
              centralKey: shell.remoteUrl,
              moduleId: parsed.moduleId,
              subPath: parsed.subPath,
              title: windowTitle,
            });
            if (opened) {
              return;
            }
          }
        }
        clearWorkspaceStack();
        navigate(resolved.appPath);
      },
      goBack: async () => {
        if (popWorkspaceStack()) {
          return;
        }
        if (dedicatedEntry) {
          moveAndroidEntryToBack();
          return;
        }
        shell.openCentralPage(true);
      },
      setTheme: shell.setTheme,
      setLocale: shell.setLocale,
    }),
    [shell, navigate, baseFrame, clearWorkspaceStack, popWorkspaceStack, dedicatedEntry, i18n.language],
  );

  const showDedicatedEntryBoot =
    Boolean(dedicatedEntry) &&
    viewKind !== 'workspace' &&
    (shell.booting ||
      resolvingBaseModule ||
      (!shell.ready && !shell.error) ||
      (shell.ready && !routeBaseModule && !shell.modulesLoaded));

  const showDedicatedEntryError =
    Boolean(dedicatedEntry) && !shell.ready && Boolean(shell.error) && !shell.booting;

  return (
    <div className="relative flex h-full w-full flex-col overflow-hidden text-foreground">
      {viewKind !== 'workspace' && <div aria-hidden="true" className="ride-ambient-canvas" />}

      <AnimatePresence initial={false}>
        {showDedicatedEntryError ? (
          <TierLayer key="tier-entry-error">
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
          <TierLayer key="tier-entry-booting">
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
        ) : viewKind === 'central' ? (
          <TierLayer key="tier-1-central">
            <CentralScreen
              bridge={shell.bridge}
              booting={shell.booting}
              ready={shell.ready}
              connectionReady={shell.connectionReady}
              url={shell.url}
              remoteUrl={shell.remoteUrl}
              centrals={shell.centrals}
              centralStatuses={shell.centralStatuses}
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
