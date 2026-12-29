import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { NavigateFunction } from 'react-router';
import { resolveModuleEntryUrl } from './hostApi';
import type { HostBridge } from './hostBridge';
import {
  resolveUiModuleTitle,
  type ModuleView,
  type ModulesUpdatedEvent,
  type SyncedUiModule,
} from './hostTypes';
import { makeModuleAppPath, safeDecodeUriComponent } from './moduleRoutes';

export interface WorkspaceFrame {
  key: string;
  id: string;
  mod: SyncedUiModule;
  subPath: string;
  appPath: string;
  customTitle?: string;
  openerTabId?: string | null;
}

export interface OpenOrFocusTabInput {
  mod: SyncedUiModule;
  subPath: string;
  appPath: string;
  customTitle?: string;
  openerTabId?: string | null;
}

export function hasOwnModuleTitle(mod: Pick<SyncedUiModule, 'title' | 'title_i18n'>): boolean {
  return (
    Boolean(mod.title?.trim()) ||
    Boolean(mod.title_i18n && Object.keys(mod.title_i18n).length > 0)
  );
}

export function resolveWorkspaceTabTitle(tab: WorkspaceFrame, locale: string): string {
  if (tab.customTitle?.trim()) return tab.customTitle.trim();
  if (hasOwnModuleTitle(tab.mod)) return resolveUiModuleTitle(tab.mod, locale);
  return tab.mod.id;
}

const PUSHED_STACK_STORAGE_KEY = 'ride.workspace.pushedStack';
const WORKSPACE_TABS_STORAGE_KEY = 'ride.workspace.tabs';

interface PersistedPushedStack {
  url: string;
  baseAppPath: string;
  frames: Array<{ moduleId: string; subPath: string; appPath: string }>;
}

interface PersistedTabEntry {
  moduleId: string;
  subPath: string;
  appPath: string;
  customTitle?: string;
  openerTabId?: string | null;
}

interface PersistedWorkspaceTabs {
  url: string;
  lastCentralPath: string;
  tabs: PersistedTabEntry[];
}

function readSessionJson<T>(key: string): T | null {
  try {
    if (typeof sessionStorage === 'undefined') return null;
    const raw = sessionStorage.getItem(key);
    if (!raw) return null;
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}

function writeSessionJson(key: string, payload: unknown): void {
  try {
    if (typeof sessionStorage === 'undefined') return;
    sessionStorage.setItem(key, JSON.stringify(payload));
  } catch {
    // ignore storage errors in restricted contexts
  }
}

function removeSessionKey(key: string): void {
  try {
    if (typeof sessionStorage === 'undefined') return;
    sessionStorage.removeItem(key);
  } catch {
    // ignore storage errors in restricted contexts
  }
}

function isCentralPath(pathname: string): boolean {
  return (
    pathname === '/' ||
    pathname === '/central' ||
    pathname === '/central/detail' ||
    pathname === '/central/candidates' ||
    pathname === '/central/about' ||
    pathname === '/central/resources' ||
    pathname.startsWith('/central/modules/')
  );
}

function isSameModuleSnapshot(cur: SyncedUiModule, upd: SyncedUiModule): boolean {
  return (
    cur.version === upd.version &&
    cur.ui_sha256 === upd.ui_sha256 &&
    cur.origin_url === upd.origin_url &&
    cur.host_role === upd.host_role &&
    cur.storage_key === upd.storage_key &&
    cur.title === upd.title
  );
}

function readPersistedStack(): PersistedPushedStack | null {
  const parsed = readSessionJson<Partial<PersistedPushedStack>>(PUSHED_STACK_STORAGE_KEY);
  if (
    !parsed ||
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
}

function readPersistedTabs(): PersistedWorkspaceTabs | null {
  const parsed = readSessionJson<Partial<PersistedWorkspaceTabs>>(WORKSPACE_TABS_STORAGE_KEY);
  if (
    !parsed ||
    typeof parsed.url !== 'string' ||
    typeof parsed.lastCentralPath !== 'string' ||
    !Array.isArray(parsed.tabs)
  ) {
    return null;
  }
  const tabs = parsed.tabs.filter(
    (t): t is PersistedTabEntry =>
      Boolean(
        t &&
          typeof t.moduleId === 'string' &&
          typeof t.subPath === 'string' &&
          typeof t.appPath === 'string',
      ),
  );
  return { url: parsed.url, lastCentralPath: parsed.lastCentralPath, tabs };
}

function pickCloseFallback(
  remaining: WorkspaceFrame[],
  closing: WorkspaceFrame,
  closingIdx: number,
): WorkspaceFrame | null {
  if (closing.openerTabId) {
    const opener = remaining.find((t) => t.id === closing.openerTabId);
    if (opener) return opener;
  }
  if (remaining.length > 0) {
    return remaining[Math.min(closingIdx, remaining.length - 1)] ?? null;
  }
  return null;
}

export interface UseWorkspaceTabsOptions {
  tabbed: boolean;
  locationPathname: string;
  locationSearch: string;
  navigate: NavigateFunction;
  url: string;
  remoteUrl: string;
  ready: boolean;
  booting: boolean;
  modules: ModuleView[];
  uiModules: SyncedUiModule[];
  workspaceLoc: { moduleId: string; subPath: string } | null;
  entryBaseModule: SyncedUiModule | null;
  resolvedWebTargetMod: SyncedUiModule | null;
  lastModulesUpdate: (ModulesUpdatedEvent & { seq: number }) | null;
  bridge: HostBridge;
  locale: string;
}

export function useWorkspaceTabs({
  tabbed,
  locationPathname,
  locationSearch,
  navigate,
  url,
  remoteUrl,
  ready,
  booting,
  modules,
  uiModules,
  workspaceLoc,
  entryBaseModule,
  resolvedWebTargetMod,
  lastModulesUpdate,
  bridge,
  locale,
}: UseWorkspaceTabsOptions) {
  const [pushedStack, setPushedStack] = useState<WorkspaceFrame[]>([]);
  const stackSeqRef = useRef(0);
  const reloadSeqRef = useRef(0);
  const closingModuleIdsRef = useRef<Set<string>>(new Set());
  const [tabs, setTabs] = useState<WorkspaceFrame[]>([]);
  const [lastCentralPath, setLastCentralPath] = useState('/central');

  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const pushedStackRef = useRef(pushedStack);
  pushedStackRef.current = pushedStack;
  const lastCentralPathRef = useRef(lastCentralPath);
  lastCentralPathRef.current = lastCentralPath;
  const modulesRef = useRef(modules);
  modulesRef.current = modules;
  const workspaceLocRef = useRef(workspaceLoc);
  workspaceLocRef.current = workspaceLoc;
  const localeRef = useRef(locale);
  localeRef.current = locale;

  const openTabForRoute = useMemo(() => {
    if (!tabbed || !workspaceLoc) return null;
    return tabs.find((t) => t.id === workspaceLoc.moduleId) ?? null;
  }, [tabbed, workspaceLoc, tabs]);

  const routeBaseModule = entryBaseModule ?? openTabForRoute?.mod ?? resolvedWebTargetMod ?? null;
  const isClosingRoute = Boolean(
    tabbed && workspaceLoc && closingModuleIdsRef.current.has(workspaceLoc.moduleId),
  );

  useEffect(() => {
    if (closingModuleIdsRef.current.size === 0) return;
    if (!workspaceLoc || !closingModuleIdsRef.current.has(workspaceLoc.moduleId)) {
      closingModuleIdsRef.current.clear();
    }
  }, [workspaceLoc]);

  const resolveValidCentralPath = useCallback((): string => {
    const candidate = lastCentralPathRef.current || '/central';
    if (candidate.startsWith('/central/modules/')) {
      const rawId = candidate.slice('/central/modules/'.length);
      const modId = rawId && !rawId.includes('/') ? safeDecodeUriComponent(rawId) : null;
      if (!modId || !modulesRef.current.some((m) => m.id === modId)) {
        return '/central/detail';
      }
    }
    return candidate;
  }, []);

  // Track last visited /central* path in tabbed mode.
  useEffect(() => {
    if (!tabbed) return;
    if (isCentralPath(locationPathname)) {
      const canonical = locationPathname === '/' ? '/central' : locationPathname;
      setLastCentralPath(canonical);
    }
  }, [tabbed, locationPathname]);

  // Reset tabs cleanly when switching to a different Central (not on transient disconnects).
  const prevCentralIdentityRef = useRef<{ url: string; remoteUrl: string } | null>(null);
  const hydratedTabsUrlRef = useRef<string | null>(null);
  useEffect(() => {
    if (!tabbed) return;
    if (!url) return;
    const prev = prevCentralIdentityRef.current;
    if (prev && (prev.url !== url || prev.remoteUrl !== remoteUrl)) {
      hydratedTabsUrlRef.current = null;
      setTabs([]);
      setLastCentralPath('/central');
      removeSessionKey(WORKSPACE_TABS_STORAGE_KEY);
    }
    prevCentralIdentityRef.current = { url, remoteUrl };
  }, [tabbed, url, remoteUrl]);

  // Hydrate desktop tabs once per Central URL from sessionStorage.
  useEffect(() => {
    if (!tabbed || !ready || !url) return;
    if (hydratedTabsUrlRef.current === url) return;
    const saved = readPersistedTabs();
    if (!saved || saved.url !== url || saved.tabs.length === 0) {
      hydratedTabsUrlRef.current = url;
      return;
    }
    let cancelled = false;
    void (async () => {
      const restored: WorkspaceFrame[] = [];
      for (const item of saved.tabs) {
        const targetMod =
          uiModules.find((m) => m.id === item.moduleId) ??
          (await bridge.moduleWebTarget?.(item.moduleId).catch((err) => {
            console.warn(
              `[useWorkspaceTabs] failed to resolve module web target "${item.moduleId}":`,
              err,
            );
            return null;
          })) ??
          null;
        if (!targetMod) continue;
        if (!resolveModuleEntryUrl(targetMod, undefined, item.subPath, url)) continue;
        restored.push({
          key: `tab-${targetMod.id}`,
          id: targetMod.id,
          mod: targetMod,
          subPath: item.subPath,
          appPath: item.appPath,
          customTitle: item.customTitle,
          openerTabId: item.openerTabId ?? null,
        });
      }
      if (cancelled) return;
      hydratedTabsUrlRef.current = url;
      if (saved.lastCentralPath && isCentralPath(saved.lastCentralPath)) {
        setLastCentralPath(saved.lastCentralPath);
      }
      if (restored.length > 0) {
        setTabs((prev) => {
          const existingIds = new Set(prev.map((t) => t.id));
          const merged = [...restored];
          for (const item of prev) {
            if (!existingIds.has(item.id)) continue;
            const idx = merged.findIndex((t) => t.id === item.id);
            if (idx >= 0) merged[idx] = item;
          }
          for (const item of prev) {
            if (!merged.some((t) => t.id === item.id)) merged.push(item);
          }
          return merged;
        });
      } else {
        removeSessionKey(WORKSPACE_TABS_STORAGE_KEY);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [tabbed, ready, url, uiModules, bridge]);

  // Persist desktop tabs whenever they change after hydration.
  useEffect(() => {
    if (!tabbed || !url) return;
    if (hydratedTabsUrlRef.current !== url) return;
    if (tabs.length === 0) {
      removeSessionKey(WORKSPACE_TABS_STORAGE_KEY);
      return;
    }
    const payload: PersistedWorkspaceTabs = {
      url,
      lastCentralPath,
      tabs: tabs.map((tab) => ({
        moduleId: tab.id,
        subPath: tab.subPath,
        appPath: tab.appPath,
        customTitle: tab.customTitle,
        openerTabId: tab.openerTabId ?? null,
      })),
    };
    writeSessionJson(WORKSPACE_TABS_STORAGE_KEY, payload);
  }, [tabbed, url, lastCentralPath, tabs]);

  // Ensure direct URL visits to /m/<id> register a tab immediately in renderedTabs and persist it in state.
  useEffect(() => {
    if (!tabbed || !workspaceLoc || !routeBaseModule || isClosingRoute) return;
    const appPath = makeModuleAppPath(workspaceLoc.moduleId, workspaceLoc.subPath);
    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.id === routeBaseModule.id);
      if (idx < 0) {
        return [
          ...prev,
          {
            key: `tab-${routeBaseModule.id}`,
            id: routeBaseModule.id,
            mod: routeBaseModule,
            subPath: workspaceLoc.subPath,
            appPath,
            openerTabId: null,
          },
        ];
      }
      const cur = prev[idx];
      if (
        cur.subPath === workspaceLoc.subPath &&
        cur.appPath === appPath &&
        isSameModuleSnapshot(cur.mod, routeBaseModule)
      ) {
        return prev;
      }
      const next = [...prev];
      next[idx] = {
        ...cur,
        mod: routeBaseModule,
        subPath: workspaceLoc.subPath,
        appPath,
      };
      return next;
    });
  }, [tabbed, workspaceLoc, routeBaseModule]);

  // Keep entry module metadata fresh in open tabs.
  useEffect(() => {
    if (!tabbed || tabs.length === 0) return;
    setTabs((prev) => {
      let changed = false;
      const next = prev.map((tab) => {
        const live = uiModules.find((m) => m.id === tab.id);
        if (live && !isSameModuleSnapshot(tab.mod, live)) {
          changed = true;
          return { ...tab, mod: live };
        }
        return tab;
      });
      return changed ? next : prev;
    });
  }, [tabbed, uiModules, tabs.length]);

  // Auto-close tabs whose module explicitly reports disabled in modules list.
  useEffect(() => {
    if (!tabbed || modules.length === 0 || tabs.length === 0) return;
    const disabledIds = new Set(modules.filter((m) => !m.enabled).map((m) => m.id));
    if (disabledIds.size === 0) return;
    const curTabs = tabsRef.current;
    const toRemove = curTabs.filter((t) => disabledIds.has(t.id));
    if (toRemove.length === 0) return;
    const remaining = curTabs.filter((t) => !disabledIds.has(t.id));
    setTabs(remaining);
    const activeId = workspaceLocRef.current?.moduleId ?? null;
    if (activeId && disabledIds.has(activeId)) {
      closingModuleIdsRef.current.add(activeId);
      const closingIdx = curTabs.findIndex((t) => t.id === activeId);
      const closing = curTabs[closingIdx];
      const nextTab = closing ? pickCloseFallback(remaining, closing, closingIdx) : null;
      navigate(nextTab ? nextTab.appPath : resolveValidCentralPath(), { replace: true });
    }
  }, [tabbed, modules, tabs.length, navigate, resolveValidCentralPath]);

  // Compute rendered tabs synchronously so direct /m/<id> route visits never flash empty.
  const renderedTabs = useMemo<WorkspaceFrame[]>(() => {
    if (!tabbed) return [];
    const refreshed = tabs.map((tab) => {
      const live = uiModules.find((m) => m.id === tab.id);
      return live && !isSameModuleSnapshot(tab.mod, live) ? { ...tab, mod: live } : tab;
    });
    if (
      !isClosingRoute &&
      workspaceLoc &&
      routeBaseModule &&
      !refreshed.some((t) => t.id === routeBaseModule.id)
    ) {
      return [
        ...refreshed,
        {
          key: `tab-${routeBaseModule.id}`,
          id: routeBaseModule.id,
          mod: routeBaseModule,
          subPath: workspaceLoc.subPath,
          appPath: makeModuleAppPath(workspaceLoc.moduleId, workspaceLoc.subPath),
          openerTabId: null,
        },
      ];
    }
    return refreshed;
  }, [tabbed, tabs, uiModules, workspaceLoc, routeBaseModule]);

  const renderedTabsRef = useRef(renderedTabs);
  renderedTabsRef.current = renderedTabs;

  // --- Non-tabbed fallback stack (Android & browser/JSDOM) ---
  const currentAppPath = `${locationPathname}${locationSearch}`;
  const baseFrame = useMemo<WorkspaceFrame | null>(() => {
    if (tabbed || !routeBaseModule || !workspaceLoc) return null;
    return {
      key: 'base',
      id: routeBaseModule.id,
      mod: routeBaseModule,
      subPath: workspaceLoc.subPath,
      appPath: makeModuleAppPath(workspaceLoc.moduleId, workspaceLoc.subPath),
    };
  }, [tabbed, routeBaseModule, workspaceLoc]);

  const clearStack = useCallback(() => {
    setPushedStack([]);
  }, []);

  const popStack = useCallback((): boolean => {
    if (pushedStackRef.current.length === 0) return false;
    setPushedStack((prev) => prev.slice(0, -1));
    return true;
  }, []);

  const pushFrame = useCallback((mod: SyncedUiModule, subPath: string, appPath: string) => {
    const nextFrame: WorkspaceFrame = {
      key: `stack-${++stackSeqRef.current}`,
      id: mod.id,
      mod,
      subPath,
      appPath,
    };
    setPushedStack((prev) => [...prev, nextFrame]);
  }, []);

  const prevWorkspaceKeyRef = useRef<string | null>(null);
  const hydratedWorkspaceKeyRef = useRef<string | null>(null);
  const workspaceKey = !tabbed && url && workspaceLoc ? `${url}::${currentAppPath}` : null;

  useEffect(() => {
    if (tabbed) return;
    if (!workspaceLoc || (!ready && !booting)) {
      prevWorkspaceKeyRef.current = null;
      hydratedWorkspaceKeyRef.current = null;
      clearStack();
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
      return;
    }
    if (!workspaceKey) return;
    if (prevWorkspaceKeyRef.current && prevWorkspaceKeyRef.current !== workspaceKey) {
      hydratedWorkspaceKeyRef.current = null;
      clearStack();
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
    }
    prevWorkspaceKeyRef.current = workspaceKey;
  }, [tabbed, workspaceLoc, ready, booting, workspaceKey, clearStack]);

  useEffect(() => {
    if (tabbed || !baseFrame || !url || !workspaceKey) return;
    if (hydratedWorkspaceKeyRef.current === workspaceKey) return;
    if (pushedStackRef.current.length > 0) {
      hydratedWorkspaceKeyRef.current = workspaceKey;
      return;
    }
    const saved = readPersistedStack();
    if (
      !saved ||
      saved.url !== url ||
      saved.baseAppPath !== baseFrame.appPath ||
      saved.frames.length === 0
    ) {
      hydratedWorkspaceKeyRef.current = workspaceKey;
      return;
    }
    let cancelled = false;
    void (async () => {
      const restored: WorkspaceFrame[] = [];
      for (const item of saved.frames) {
        const targetMod =
          uiModules.find((m) => m.id === item.moduleId) ??
          (await bridge.moduleWebTarget?.(item.moduleId).catch((err) => {
            console.warn(
              `[useWorkspaceTabs] failed to resolve module web target "${item.moduleId}":`,
              err,
            );
            return null;
          })) ??
          null;
        if (!targetMod) continue;
        if (!resolveModuleEntryUrl(targetMod, undefined, item.subPath, url)) continue;
        restored.push({
          key: `stack-${++stackSeqRef.current}`,
          id: targetMod.id,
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
        removeSessionKey(PUSHED_STACK_STORAGE_KEY);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [tabbed, baseFrame, url, uiModules, bridge, workspaceKey]);

  useEffect(() => {
    if (tabbed || !baseFrame || !url || !workspaceKey) return;
    if (hydratedWorkspaceKeyRef.current !== workspaceKey) return;
    if (pushedStack.length > 0) {
      const payload: PersistedPushedStack = {
        url,
        baseAppPath: baseFrame.appPath,
        frames: pushedStack.map((frame) => ({
          moduleId: frame.mod.id,
          subPath: frame.subPath,
          appPath: frame.appPath,
        })),
      };
      writeSessionJson(PUSHED_STACK_STORAGE_KEY, payload);
    } else {
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
    }
  }, [tabbed, baseFrame, url, workspaceKey, pushedStack]);

  // Shared modules_updated hot-reload / removal sync for both tabs and pushedStack.
  const lastUpdateSeqRef = useRef(0);
  useEffect(() => {
    const update = lastModulesUpdate;
    if (!update || update.seq <= lastUpdateSeqRef.current) return;
    lastUpdateSeqRef.current = update.seq;
    const currentFrames = tabbed ? tabsRef.current : pushedStackRef.current;
    if (currentFrames.length === 0) return;
    const changedSet = new Set(update.changed_modules);
    const affectedIds = [...new Set(currentFrames.map((f) => f.mod.id))].filter((id) =>
      changedSet.has(id),
    );
    if (affectedIds.length === 0) return;
    let cancelled = false;
    void (async () => {
      type SyncOutcome = { kind: 'update'; mod: SyncedUiModule } | { kind: 'remove' };
      const outcomes = new Map<string, SyncOutcome>();
      for (const id of affectedIds) {
        const entryHit = update.ui_modules.find((m) => m.id === id) ?? null;
        if (entryHit) {
          outcomes.set(id, { kind: 'update', mod: entryHit });
        } else if (bridge.moduleWebTarget) {
          try {
            const target = await bridge.moduleWebTarget(id);
            outcomes.set(id, target ? { kind: 'update', mod: target } : { kind: 'remove' });
          } catch (err) {
            console.error(`failed to refresh open module target \`${id}\`:`, err);
          }
        } else {
          outcomes.set(id, { kind: 'remove' });
        }
      }
      if (cancelled || outcomes.size === 0) return;
      const applyUpdate = (prev: WorkspaceFrame[]): WorkspaceFrame[] => {
        let changed = false;
        const next: WorkspaceFrame[] = [];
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
          if (isSameModuleSnapshot(frame.mod, outcome.mod)) {
            next.push(frame);
          } else {
            changed = true;
            next.push({ ...frame, mod: outcome.mod });
          }
        }
        return changed ? next : prev;
      };
      if (tabbed) {
        const prev = tabsRef.current;
        const next = applyUpdate(prev);
        if (next !== prev) {
          setTabs(next);
          const activeId = workspaceLocRef.current?.moduleId ?? null;
          if (activeId && outcomes.get(activeId)?.kind === 'remove') {
            closingModuleIdsRef.current.add(activeId);
            const closingIdx = prev.findIndex((t) => t.id === activeId);
            const closing = prev[closingIdx];
            const fallback = closing ? pickCloseFallback(next, closing, closingIdx) : null;
            navigate(fallback ? fallback.appPath : resolveValidCentralPath(), { replace: true });
          }
        }
      } else {
        setPushedStack(applyUpdate);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [tabbed, lastModulesUpdate, bridge, navigate, resolveValidCentralPath]);

  const stackFrames = useMemo<WorkspaceFrame[]>(() => {
    if (tabbed || !baseFrame) return [];
    if (pushedStack.length === 0) return [baseFrame];
    const refreshed = pushedStack.map((frame) => {
      const live = uiModules.find((m) => m.id === frame.mod.id);
      return live ? { ...frame, mod: live } : frame;
    });
    return [baseFrame, ...refreshed];
  }, [tabbed, baseFrame, pushedStack, uiModules]);

  const frames = tabbed ? renderedTabs : stackFrames;
  const activeTabId =
    tabbed && workspaceLoc && renderedTabs.some((t) => t.id === workspaceLoc.moduleId)
      ? workspaceLoc.moduleId
      : null;

  const openOrFocusTab = useCallback(
    ({ mod, subPath, appPath, customTitle, openerTabId }: OpenOrFocusTabInput) => {
      const trimmedTitle = customTitle?.trim();
      const effectiveCustomTitle =
        !hasOwnModuleTitle(mod) && trimmedTitle
          ? trimmedTitle
          : hasOwnModuleTitle(mod) &&
              trimmedTitle &&
              trimmedTitle !== resolveUiModuleTitle(mod, localeRef.current)
            ? trimmedTitle
            : undefined;
      closingModuleIdsRef.current.delete(mod.id);
      setTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === mod.id);
        if (idx >= 0) {
          const cur = prev[idx];
          const next = [...prev];
          next[idx] = {
            ...cur,
            mod,
            subPath,
            appPath,
            customTitle: effectiveCustomTitle ?? cur.customTitle,
            openerTabId:
              cur.openerTabId ?? (openerTabId && openerTabId !== mod.id ? openerTabId : null),
          };
          return next;
        }
        return [
          ...prev,
          {
            key: `tab-${mod.id}`,
            id: mod.id,
            mod,
            subPath,
            appPath,
            customTitle: effectiveCustomTitle,
            openerTabId: openerTabId && openerTabId !== mod.id ? openerTabId : null,
          },
        ];
      });
      navigate(appPath);
    },
    [navigate],
  );

  const activateCentralTab = useCallback(
    (overridePath?: string) => {
      navigate(overridePath ?? resolveValidCentralPath());
    },
    [navigate, resolveValidCentralPath],
  );

  const activateTab = useCallback(
    (moduleId: string) => {
      const tab = renderedTabsRef.current.find((t) => t.id === moduleId);
      if (tab) navigate(tab.appPath);
    },
    [navigate],
  );

  const closeTab = useCallback(
    (moduleId: string): boolean => {
      const current = renderedTabsRef.current;
      const idx = current.findIndex((t) => t.id === moduleId);
      if (idx < 0) return false;
      const closing = current[idx];
      const remaining = current.filter((t) => t.id !== moduleId);
      setTabs(remaining);
      if (workspaceLocRef.current?.moduleId === moduleId) {
        closingModuleIdsRef.current.add(moduleId);
        const nextTab = pickCloseFallback(remaining, closing, idx);
        navigate(nextTab ? nextTab.appPath : resolveValidCentralPath(), { replace: true });
      }
      return true;
    },
    [navigate, resolveValidCentralPath],
  );

  const reloadTab = useCallback((moduleId: string) => {
    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.id === moduleId);
      if (idx < 0) return prev;
      const cur = prev[idx];
      const next = [...prev];
      next[idx] = { ...cur, key: `tab-${cur.id}-${++reloadSeqRef.current}` };
      return next;
    });
  }, []);

  const closeOtherTabs = useCallback(
    (keepModuleId: string) => {
      const current = renderedTabsRef.current;
      const kept = current.find((t) => t.id === keepModuleId);
      if (!kept || current.length <= 1) return;
      setTabs([{ ...kept, openerTabId: null }]);
      const activeId = workspaceLocRef.current?.moduleId;
      if (activeId && activeId !== keepModuleId) {
        closingModuleIdsRef.current.add(activeId);
        navigate(kept.appPath, { replace: true });
      }
    },
    [navigate],
  );

  const closeTabsToRight = useCallback(
    (moduleId: string) => {
      const current = renderedTabsRef.current;
      const idx = current.findIndex((t) => t.id === moduleId);
      if (idx < 0 || idx >= current.length - 1) return;
      const remaining = current.slice(0, idx + 1);
      setTabs(remaining);
      const activeId = workspaceLocRef.current?.moduleId;
      if (activeId && !remaining.some((t) => t.id === activeId)) {
        closingModuleIdsRef.current.add(activeId);
        navigate(current[idx].appPath, { replace: true });
      }
    },
    [navigate],
  );

  const closeAllTabs = useCallback(() => {
    if (renderedTabsRef.current.length === 0) return;
    setTabs([]);
    if (workspaceLocRef.current !== null) {
      closingModuleIdsRef.current.add(workspaceLocRef.current.moduleId);
      navigate(resolveValidCentralPath(), { replace: true });
    }
  }, [navigate, resolveValidCentralPath]);

  const findOpenModule = useCallback(
    (moduleId: string): SyncedUiModule | null => {
      const list = tabbed ? renderedTabsRef.current : pushedStackRef.current;
      return list.find((f) => f.mod.id === moduleId)?.mod ?? null;
    },
    [tabbed],
  );

  // Desktop keyboard shortcuts: Ctrl+Tab/Shift+Tab, Ctrl/Cmd+W, Ctrl/Cmd+1..9, Ctrl/Cmd+,.
  useEffect(() => {
    if (!tabbed) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      const keyLower = e.key.toLowerCase();

      if (
        e.ctrlKey &&
        !e.altKey &&
        !e.metaKey &&
        (e.key === 'Tab' || e.key === 'PageDown' || e.key === 'PageUp')
      ) {
        const curTabs = renderedTabsRef.current;
        if (curTabs.length === 0) return;
        e.preventDefault();
        const ring = ['__central__', ...curTabs.map((t) => t.id)];
        const activeId =
          workspaceLocRef.current && curTabs.some((t) => t.id === workspaceLocRef.current!.moduleId)
            ? workspaceLocRef.current.moduleId
            : null;
        const curIdx = activeId ? 1 + curTabs.findIndex((t) => t.id === activeId) : 0;
        const step = e.key === 'PageUp' || (e.key === 'Tab' && e.shiftKey) ? -1 : 1;
        const nextIdx = (curIdx + step + ring.length) % ring.length;
        if (nextIdx === 0) {
          activateCentralTab();
        } else {
          activateTab(ring[nextIdx]);
        }
        return;
      }

      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;

      if (keyLower === 'w' && !e.shiftKey) {
        e.preventDefault();
        const activeId =
          workspaceLocRef.current &&
          renderedTabsRef.current.some((t) => t.id === workspaceLocRef.current!.moduleId)
            ? workspaceLocRef.current.moduleId
            : null;
        if (activeId) {
          closeTab(activeId);
        }
        return;
      }

      if (e.key === ',') {
        e.preventDefault();
        activateCentralTab('/central/detail');
        return;
      }

      if (!e.shiftKey && e.key >= '1' && e.key <= '9') {
        e.preventDefault();
        const num = Number(e.key);
        const curTabs = renderedTabsRef.current;
        if (num === 1) {
          activateCentralTab();
        } else if (num === 9) {
          const last = curTabs[curTabs.length - 1];
          if (last) activateTab(last.id);
          else activateCentralTab();
        } else {
          const target = curTabs[num - 2];
          if (target) activateTab(target.id);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [tabbed, activateCentralTab, activateTab, closeTab]);

  return {
    frames,
    tabs: renderedTabs,
    activeTabId,
    openTabMod: openTabForRoute?.mod ?? null,
    isClosingRoute,
    baseFrame,
    openOrFocusTab,
    activateCentralTab,
    activateTab,
    closeTab,
    reloadTab,
    closeOtherTabs,
    closeTabsToRight,
    closeAllTabs,
    clearStack,
    popStack,
    pushFrame,
    findOpenModule,
  };
}
