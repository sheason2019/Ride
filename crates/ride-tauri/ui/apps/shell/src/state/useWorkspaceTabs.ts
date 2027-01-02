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
import { makeModuleAppPath, parseAppPath, parseAppRoute } from './moduleRoutes';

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
  return Boolean(mod.title?.trim() || (mod.title_i18n && Object.keys(mod.title_i18n).length > 0));
}

export function resolveWorkspaceTabTitle(tab: WorkspaceFrame, locale: string): string {
  if (tab.customTitle?.trim()) return tab.customTitle.trim();
  return hasOwnModuleTitle(tab.mod) ? resolveUiModuleTitle(tab.mod, locale) : tab.mod.id;
}

const PUSHED_STACK_STORAGE_KEY = 'ride.workspace.pushedStack';
const WORKSPACE_TABS_STORAGE_KEY = 'ride.workspace.tabs';

interface PersistedEntry {
  moduleId: string;
  subPath: string;
  appPath: string;
  customTitle?: string;
  openerTabId?: string | null;
}

const readSessionJson = <T,>(key: string): T | null => {
  try {
    const raw = typeof sessionStorage === 'undefined' ? null : sessionStorage.getItem(key);
    return raw ? (JSON.parse(raw) as T) : null;
  } catch {
    return null;
  }
};

const writeSessionJson = (key: string, payload: unknown): void => {
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.setItem(key, JSON.stringify(payload));
  } catch {
    // ignore storage errors in restricted contexts
  }
};

const removeSessionKey = (key: string): void => {
  try {
    if (typeof sessionStorage !== 'undefined') sessionStorage.removeItem(key);
  } catch {
    // ignore storage errors in restricted contexts
  }
};

const isSameMod = (cur: SyncedUiModule, upd: SyncedUiModule): boolean =>
  cur.version === upd.version &&
  cur.ui_sha256 === upd.ui_sha256 &&
  cur.origin_url === upd.origin_url &&
  cur.host_role === upd.host_role &&
  cur.storage_key === upd.storage_key &&
  cur.title === upd.title;

const isValidEntry = (v: unknown): v is PersistedEntry =>
  Boolean(
    v &&
      typeof v === 'object' &&
      typeof (v as PersistedEntry).moduleId === 'string' &&
      typeof (v as PersistedEntry).subPath === 'string' &&
      typeof (v as PersistedEntry).appPath === 'string',
  );

function pickCloseFallback(
  remaining: WorkspaceFrame[],
  closing: WorkspaceFrame,
  closingIdx: number,
): WorkspaceFrame | null {
  if (closing.openerTabId) {
    const opener = remaining.find((t) => t.id === closing.openerTabId);
    if (opener) return opener;
  }
  return remaining.length > 0 ? (remaining[Math.min(closingIdx, remaining.length - 1)] ?? null) : null;
}

async function resolvePersistedFrames(
  items: PersistedEntry[],
  uiModules: SyncedUiModule[],
  bridge: HostBridge,
  url: string,
  keyFor: (mod: SyncedUiModule, idx: number) => string,
): Promise<WorkspaceFrame[]> {
  const out: WorkspaceFrame[] = [];
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i];
    const targetMod =
      uiModules.find((m) => m.id === item.moduleId) ??
      (await bridge.moduleWebTarget?.(item.moduleId).catch((err) => {
        console.warn(`[useWorkspaceTabs] failed to resolve "${item.moduleId}":`, err);
        return null;
      })) ??
      null;
    if (targetMod && resolveModuleEntryUrl(targetMod, undefined, item.subPath, url)) {
      out.push({
        key: keyFor(targetMod, i),
        id: targetMod.id,
        mod: targetMod,
        subPath: item.subPath,
        appPath: item.appPath,
        customTitle: item.customTitle,
        openerTabId: item.openerTabId ?? null,
      });
    }
  }
  return out;
}

function refreshMods(frames: WorkspaceFrame[], uiModules: SyncedUiModule[]): WorkspaceFrame[] {
  let changed = false;
  const next = frames.map((f) => {
    const live = uiModules.find((m) => m.id === f.id);
    if (live && !isSameMod(f.mod, live)) {
      changed = true;
      return { ...f, mod: live };
    }
    return f;
  });
  return changed ? next : frames;
}

const toPersisted = (f: WorkspaceFrame): PersistedEntry => ({
  moduleId: f.id,
  subPath: f.subPath,
  appPath: f.appPath,
  customTitle: f.customTitle,
  openerTabId: f.openerTabId ?? null,
});

export interface UseWorkspaceTabsOptions {
  tabbed: boolean;
  locationPathname: string;
  locationSearch: string;
  navigate: NavigateFunction;
  url: string;
  remoteUrl: string;
  ready: boolean;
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
  modules,
  uiModules,
  workspaceLoc,
  entryBaseModule,
  resolvedWebTargetMod,
  lastModulesUpdate,
  bridge,
  locale,
}: UseWorkspaceTabsOptions) {
  const [tabs, setTabs] = useState<WorkspaceFrame[]>([]);
  const [stack, setStack] = useState<WorkspaceFrame[]>([]);
  const [lastCentralPath, setLastCentralPath] = useState('/central');
  const stackSeqRef = useRef(0);
  const reloadSeqRef = useRef(0);
  const closingFromAppPathRef = useRef<string | null>(null);
  const internalStackTargetRef = useRef<string | null>(null);
  const prevCentralRef = useRef<{ url: string; remoteUrl: string } | null>(null);
  const hydratedTabsUrlRef = useRef<string | null>(null);
  const hydratedStackKeyRef = useRef<string | null>(null);
  const lastUpdateSeqRef = useRef(0);

  const currentAppPath = `${locationPathname}${locationSearch}`;
  const currentAppPathRef = useRef(currentAppPath);
  currentAppPathRef.current = currentAppPath;
  const tabsRef = useRef(tabs);
  tabsRef.current = tabs;
  const stackRef = useRef(stack);
  stackRef.current = stack;
  const lastCentralPathRef = useRef(lastCentralPath);
  lastCentralPathRef.current = lastCentralPath;
  const modulesRef = useRef(modules);
  modulesRef.current = modules;
  const workspaceLocRef = useRef(workspaceLoc);
  workspaceLocRef.current = workspaceLoc;
  const localeRef = useRef(locale);
  localeRef.current = locale;

  const openTabMod = useMemo(() => {
    if (!workspaceLoc) return null;
    if (tabbed) return tabs.find((t) => t.id === workspaceLoc.moduleId)?.mod ?? null;
    if (stack.length > 1) return stack.find((f) => f.id === workspaceLoc.moduleId)?.mod ?? null;
    return null;
  }, [tabbed, workspaceLoc, tabs, stack]);

  const routeBaseModule = entryBaseModule ?? openTabMod ?? resolvedWebTargetMod ?? null;
  const isClosingRoute = tabbed && closingFromAppPathRef.current === currentAppPath;

  useEffect(() => {
    if (closingFromAppPathRef.current !== null && closingFromAppPathRef.current !== currentAppPath) {
      closingFromAppPathRef.current = null;
    }
  }, [currentAppPath]);

  const resolveValidCentralPath = useCallback((): string => {
    const parsed = parseAppPath(lastCentralPathRef.current || '/central');
    if (parsed.tier !== 'central') return '/central';
    if (parsed.central.kind === 'module') {
      const targetId = parsed.central.moduleId;
      if (!modulesRef.current.some((m) => m.id === targetId)) return '/central/detail';
    }
    return parsed.canonicalPath;
  }, []);

  const navigateAwayFromRemoved = useCallback(
    (prev: WorkspaceFrame[], next: WorkspaceFrame[], removedActiveId: string | null) => {
      if (!removedActiveId) return;
      if (tabbed) {
        closingFromAppPathRef.current = currentAppPathRef.current;
        const closingIdx = prev.findIndex((t) => t.id === removedActiveId);
        const closing = prev[closingIdx];
        const fallback = closing ? pickCloseFallback(next, closing, closingIdx) : null;
        navigate(fallback ? fallback.appPath : resolveValidCentralPath(), { replace: true });
      } else {
        const nextTop = next[next.length - 1] ?? null;
        internalStackTargetRef.current = nextTop ? nextTop.appPath : null;
        navigate(nextTop ? nextTop.appPath : '/central/detail', { replace: true });
      }
    },
    [tabbed, navigate, resolveValidCentralPath],
  );

  // Track last visited /central* path in tabbed mode.
  useEffect(() => {
    if (!tabbed) return;
    const parsed = parseAppRoute(locationPathname, locationSearch);
    if (parsed.tier === 'root') setLastCentralPath('/central');
    else if (parsed.tier === 'central') setLastCentralPath(parsed.canonicalPath);
  }, [tabbed, locationPathname, locationSearch]);

  // Reset tabs/stack cleanly when switching to a different Central.
  useEffect(() => {
    if (!url) return;
    const prev = prevCentralRef.current;
    if (prev && (prev.url !== url || prev.remoteUrl !== remoteUrl)) {
      hydratedTabsUrlRef.current = null;
      hydratedStackKeyRef.current = null;
      if (tabbed) {
        setTabs([]);
        setLastCentralPath('/central');
        removeSessionKey(WORKSPACE_TABS_STORAGE_KEY);
      } else {
        setStack([]);
        removeSessionKey(PUSHED_STACK_STORAGE_KEY);
      }
    }
    prevCentralRef.current = { url, remoteUrl };
  }, [tabbed, url, remoteUrl]);

  // Hydrate desktop tabs once per Central URL.
  useEffect(() => {
    if (!tabbed || !ready || !url || hydratedTabsUrlRef.current === url) return;
    const saved = readSessionJson<{ url?: string; lastCentralPath?: string; tabs?: unknown[] }>(
      WORKSPACE_TABS_STORAGE_KEY,
    );
    const items = saved && saved.url === url && Array.isArray(saved.tabs) ? saved.tabs.filter(isValidEntry) : [];
    if (items.length === 0) {
      hydratedTabsUrlRef.current = url;
      return;
    }
    let cancelled = false;
    void resolvePersistedFrames(items, uiModules, bridge, url, (m) => `tab-${m.id}`).then((restored) => {
      if (cancelled) return;
      hydratedTabsUrlRef.current = url;
      const savedCentral = parseAppPath(typeof saved?.lastCentralPath === 'string' ? saved.lastCentralPath : '');
      if (savedCentral.tier === 'central') setLastCentralPath(savedCentral.canonicalPath);
      if (restored.length === 0) return removeSessionKey(WORKSPACE_TABS_STORAGE_KEY);
      setTabs((prev) => {
        const merged = [...restored];
        for (const item of prev) {
          const idx = merged.findIndex((t) => t.id === item.id);
          if (idx >= 0) merged[idx] = item;
          else merged.push(item);
        }
        return merged;
      });
    });
    return () => {
      cancelled = true;
    };
  }, [tabbed, ready, url, uiModules, bridge]);

  // Persist desktop tabs after hydration.
  useEffect(() => {
    if (!tabbed || !url || hydratedTabsUrlRef.current !== url) return;
    if (tabs.length === 0) return removeSessionKey(WORKSPACE_TABS_STORAGE_KEY);
    writeSessionJson(WORKSPACE_TABS_STORAGE_KEY, { url, lastCentralPath, tabs: tabs.map(toPersisted) });
  }, [tabbed, url, lastCentralPath, tabs]);

  // Ensure direct URL visits to /m/<id> register a tab and keep its subPath aligned.
  useEffect(() => {
    if (!tabbed || !workspaceLoc || !routeBaseModule || isClosingRoute) return;
    const appPath = makeModuleAppPath(workspaceLoc.moduleId, workspaceLoc.subPath);
    setTabs((prev) => {
      const idx = prev.findIndex((t) => t.id === routeBaseModule.id);
      if (idx < 0) {
        return [...prev, { key: `tab-${routeBaseModule.id}`, id: routeBaseModule.id, mod: routeBaseModule, subPath: workspaceLoc.subPath, appPath, openerTabId: null }];
      }
      const cur = prev[idx];
      if (cur.subPath === workspaceLoc.subPath && cur.appPath === appPath && isSameMod(cur.mod, routeBaseModule)) {
        return prev;
      }
      const next = [...prev];
      next[idx] = { ...cur, mod: routeBaseModule, subPath: workspaceLoc.subPath, appPath };
      return next;
    });
  }, [tabbed, workspaceLoc, routeBaseModule, isClosingRoute]);

  // Keep open frame module metadata fresh.
  useEffect(() => {
    if (tabbed && tabs.length > 0) setTabs((prev) => refreshMods(prev, uiModules));
    else if (!tabbed && stack.length > 0) setStack((prev) => refreshMods(prev, uiModules));
  }, [tabbed, uiModules, tabs.length, stack.length]);

  const renderedTabs = useMemo<WorkspaceFrame[]>(() => {
    if (!tabbed) return [];
    const refreshed = refreshMods(tabs, uiModules);
    if (!isClosingRoute && workspaceLoc && routeBaseModule && !refreshed.some((t) => t.id === routeBaseModule.id)) {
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
  }, [tabbed, tabs, uiModules, workspaceLoc, routeBaseModule, isClosingRoute]);
  const renderedTabsRef = useRef(renderedTabs);
  renderedTabsRef.current = renderedTabs;

  // --- Unified URL-synced stack (Android & browser/JSDOM) ---
  const effectiveStack = useMemo<WorkspaceFrame[]>(() => {
    if (tabbed || !workspaceLoc) return [];
    const refreshed = refreshMods(stack, uiModules);
    const canonicalAppPath = makeModuleAppPath(workspaceLoc.moduleId, workspaceLoc.subPath);
    if (refreshed.length <= 1 && !routeBaseModule) return [];
    if (refreshed.length === 0 && routeBaseModule) {
      return [{ key: 'base', id: routeBaseModule.id, mod: routeBaseModule, subPath: workspaceLoc.subPath, appPath: canonicalAppPath }];
    }
    const top = refreshed[refreshed.length - 1];
    if (top.appPath === canonicalAppPath || internalStackTargetRef.current === canonicalAppPath) {
      return refreshed;
    }
    const ancestorIdx = refreshed.findIndex((f) => f.appPath === canonicalAppPath);
    if (ancestorIdx >= 0) return refreshed.slice(0, ancestorIdx + 1);
    if (top.mod.id === workspaceLoc.moduleId) {
      return [...refreshed.slice(0, -1), { ...top, mod: routeBaseModule ?? top.mod, subPath: workspaceLoc.subPath, appPath: canonicalAppPath }];
    }
    if (!routeBaseModule) return [];
    return [{ key: `stack-${stackSeqRef.current + 1}`, id: routeBaseModule.id, mod: routeBaseModule, subPath: workspaceLoc.subPath, appPath: canonicalAppPath }];
  }, [tabbed, stack, uiModules, workspaceLoc, routeBaseModule]);
  const effectiveStackRef = useRef(effectiveStack);
  effectiveStackRef.current = effectiveStack;

  // Reconcile non-tabbed stack state on external URL changes (popstate / deep links).
  useEffect(() => {
    if (tabbed) return;
    if (currentAppPath === internalStackTargetRef.current) {
      internalStackTargetRef.current = null;
      return;
    }
    if (!workspaceLoc) {
      if (stackRef.current.length > 0) setStack([]);
      hydratedStackKeyRef.current = null;
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
      return;
    }
    const cur = stackRef.current;
    if (cur.length === 0) return;
    const canonicalAppPath = makeModuleAppPath(workspaceLoc.moduleId, workspaceLoc.subPath);
    if (cur[cur.length - 1].appPath === canonicalAppPath) return;
    const ancestorIdx = cur.findIndex((f) => f.appPath === canonicalAppPath);
    if (ancestorIdx >= 0) return setStack(cur.slice(0, ancestorIdx + 1));
    if (cur[cur.length - 1].mod.id === workspaceLoc.moduleId) {
      return setStack([...cur.slice(0, -1), { ...cur[cur.length - 1], mod: routeBaseModule ?? cur[cur.length - 1].mod, subPath: workspaceLoc.subPath, appPath: canonicalAppPath }]);
    }
    if (routeBaseModule) {
      setStack([{ key: `stack-${++stackSeqRef.current}`, id: routeBaseModule.id, mod: routeBaseModule, subPath: workspaceLoc.subPath, appPath: canonicalAppPath }]);
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
    }
  }, [tabbed, currentAppPath, workspaceLoc, routeBaseModule]);

  // Hydrate non-tabbed stack on reload at saved topAppPath.
  useEffect(() => {
    if (tabbed || !ready || !url || !workspaceLoc) return;
    const hydrationKey = `${url}::${currentAppPath}`;
    if (hydratedStackKeyRef.current === hydrationKey) return;
    if (stackRef.current.length > 1) {
      hydratedStackKeyRef.current = hydrationKey;
      return;
    }
    const saved = readSessionJson<{ url?: string; topAppPath?: string; frames?: unknown[] }>(
      PUSHED_STACK_STORAGE_KEY,
    );
    const items =
      saved && saved.url === url && saved.topAppPath === currentAppPath && Array.isArray(saved.frames)
        ? saved.frames.filter(isValidEntry)
        : [];
    if (items.length <= 1) {
      hydratedStackKeyRef.current = hydrationKey;
      return;
    }
    let cancelled = false;
    void resolvePersistedFrames(items, uiModules, bridge, url, (_m, idx) =>
      idx === 0 ? 'base' : `stack-${++stackSeqRef.current}`,
    ).then((restored) => {
      if (cancelled) return;
      hydratedStackKeyRef.current = hydrationKey;
      if (restored.length > 1 && restored[restored.length - 1].appPath === currentAppPath) {
        setStack(restored);
      } else {
        removeSessionKey(PUSHED_STACK_STORAGE_KEY);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [tabbed, ready, url, workspaceLoc, currentAppPath, uiModules, bridge]);

  // Persist non-tabbed stack when depth > 1.
  useEffect(() => {
    if (tabbed || !url) return;
    if (stack.length > 1) {
      writeSessionJson(PUSHED_STACK_STORAGE_KEY, {
        url,
        topAppPath: stack[stack.length - 1].appPath,
        frames: stack.map(toPersisted),
      });
    } else if (stack.length === 1 && hydratedStackKeyRef.current?.startsWith(`${url}::`)) {
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
    }
  }, [tabbed, url, stack, currentAppPath]);

  // Auto-close disabled modules across both tabs and stack.
  useEffect(() => {
    const currentFrames = tabbed ? tabsRef.current : stackRef.current;
    if (modules.length === 0 || currentFrames.length === 0) return;
    const disabledIds = new Set(modules.filter((m) => !m.enabled).map((m) => m.id));
    if (disabledIds.size === 0 || !currentFrames.some((f) => disabledIds.has(f.id))) return;
    const remaining = currentFrames.filter((f) => !disabledIds.has(f.id));
    (tabbed ? setTabs : setStack)(remaining);
    const activeId = workspaceLocRef.current?.moduleId ?? null;
    navigateAwayFromRemoved(currentFrames, remaining, activeId && disabledIds.has(activeId) ? activeId : null);
  }, [tabbed, modules, tabs.length, stack.length, navigateAwayFromRemoved]);

  // Shared modules_updated hot-reload / removal sync.
  useEffect(() => {
    const update = lastModulesUpdate;
    if (!update || update.seq <= lastUpdateSeqRef.current) return;
    lastUpdateSeqRef.current = update.seq;
    const currentFrames = tabbed ? tabsRef.current : stackRef.current;
    if (currentFrames.length === 0) return;
    const changedSet = new Set(update.changed_modules);
    const affectedIds = [...new Set(currentFrames.map((f) => f.mod.id))].filter((id) => changedSet.has(id));
    if (affectedIds.length === 0) return;
    let cancelled = false;
    void (async () => {
      const outcomes = new Map<string, { kind: 'update'; mod: SyncedUiModule } | { kind: 'remove' }>();
      for (const id of affectedIds) {
        const entryHit = update.ui_modules.find((m) => m.id === id) ?? null;
        if (entryHit) outcomes.set(id, { kind: 'update', mod: entryHit });
        else if (bridge.moduleWebTarget) {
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
      const prev = tabbed ? tabsRef.current : stackRef.current;
      let changed = false;
      const next: WorkspaceFrame[] = [];
      for (const frame of prev) {
        const outcome = outcomes.get(frame.mod.id);
        if (!outcome) next.push(frame);
        else if (outcome.kind === 'remove') changed = true;
        else if (isSameMod(frame.mod, outcome.mod)) next.push(frame);
        else {
          changed = true;
          next.push({ ...frame, mod: outcome.mod });
        }
      }
      if (!changed) return;
      (tabbed ? setTabs : setStack)(next);
      const activeId = workspaceLocRef.current?.moduleId ?? null;
      navigateAwayFromRemoved(prev, next, activeId && outcomes.get(activeId)?.kind === 'remove' ? activeId : null);
    })();
    return () => {
      cancelled = true;
    };
  }, [tabbed, lastModulesUpdate, bridge, navigateAwayFromRemoved]);

  const frames = tabbed ? renderedTabs : effectiveStack;
  const baseFrame = tabbed ? null : (effectiveStack[0] ?? null);
  const activeTabId =
    tabbed && workspaceLoc && renderedTabs.some((t) => t.id === workspaceLoc.moduleId)
      ? workspaceLoc.moduleId
      : null;

  const openOrFocusTab = useCallback(
    ({ mod, subPath, appPath, customTitle, openerTabId }: OpenOrFocusTabInput) => {
      const trimmed = customTitle?.trim();
      const effectiveCustomTitle =
        !hasOwnModuleTitle(mod) && trimmed
          ? trimmed
          : hasOwnModuleTitle(mod) && trimmed && trimmed !== resolveUiModuleTitle(mod, localeRef.current)
            ? trimmed
            : undefined;
      closingFromAppPathRef.current = null;
      setTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === mod.id);
        const safeOpener = openerTabId && openerTabId !== mod.id ? openerTabId : null;
        if (idx >= 0) {
          const cur = prev[idx];
          const next = [...prev];
          next[idx] = { ...cur, mod, subPath, appPath, customTitle: effectiveCustomTitle ?? cur.customTitle, openerTabId: cur.openerTabId ?? safeOpener };
          return next;
        }
        return [...prev, { key: `tab-${mod.id}`, id: mod.id, mod, subPath, appPath, customTitle: effectiveCustomTitle, openerTabId: safeOpener }];
      });
      navigate(appPath);
    },
    [navigate],
  );

  const clearStack = useCallback(() => {
    internalStackTargetRef.current = null;
    setStack([]);
    removeSessionKey(PUSHED_STACK_STORAGE_KEY);
  }, []);

  const popStack = useCallback((): boolean => {
    const cur = effectiveStackRef.current;
    if (cur.length <= 1) return false;
    const remaining = cur.slice(0, -1);
    const nextTop = remaining[remaining.length - 1];
    internalStackTargetRef.current = nextTop.appPath;
    setStack(remaining);
    if (remaining.length <= 1) {
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
    }
    navigate(nextTop.appPath, { replace: true });
    return true;
  }, [navigate]);

  const pushFrame = useCallback(
    (mod: SyncedUiModule, subPath: string, appPath: string, customTitle?: string) => {
      internalStackTargetRef.current = appPath;
      setStack([...effectiveStackRef.current, { key: `stack-${++stackSeqRef.current}`, id: mod.id, mod, subPath, appPath, customTitle }]);
      navigate(appPath);
    },
    [navigate],
  );

  const replaceRootFrame = useCallback(
    (mod: SyncedUiModule, subPath: string, appPath: string) => {
      const cur = effectiveStackRef.current;
      internalStackTargetRef.current = appPath;
      setStack(
        cur.length === 1 && cur[0].mod.id === mod.id
          ? [{ ...cur[0], mod, subPath, appPath }]
          : [{ key: `stack-${++stackSeqRef.current}`, id: mod.id, mod, subPath, appPath }],
      );
      removeSessionKey(PUSHED_STACK_STORAGE_KEY);
      navigate(appPath);
    },
    [navigate],
  );

  const syncFrameSubPath = useCallback(
    (frameKey: string, nextSubPath: string, replace: boolean) => {
      if (tabbed) {
        const target = renderedTabsRef.current.find((t) => t.key === frameKey);
        if (!target) return;
        const nextAppPath = makeModuleAppPath(target.mod.id, nextSubPath);
        setTabs((prev) => prev.map((t) => (t.key === frameKey ? { ...t, subPath: nextSubPath, appPath: nextAppPath } : t)));
        if (workspaceLocRef.current?.moduleId === target.mod.id && currentAppPathRef.current !== nextAppPath) {
          navigate(nextAppPath, { replace });
        }
        return;
      }
      const cur = effectiveStackRef.current;
      const idx = cur.findIndex((f) => f.key === frameKey);
      if (idx < 0) return;
      const nextAppPath = makeModuleAppPath(cur[idx].mod.id, nextSubPath);
      const next = [...cur];
      next[idx] = { ...cur[idx], subPath: nextSubPath, appPath: nextAppPath };
      if (idx === cur.length - 1 && currentAppPathRef.current !== nextAppPath) {
        internalStackTargetRef.current = nextAppPath;
        setStack(next);
        navigate(nextAppPath, { replace });
      } else {
        setStack(next);
      }
    },
    [tabbed, navigate],
  );

  const activateCentralTab = useCallback(
    (overridePath?: string) => navigate(overridePath ?? resolveValidCentralPath()),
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
      const remaining = current.filter((t) => t.id !== moduleId);
      setTabs(remaining);
      if (workspaceLocRef.current?.moduleId === moduleId) {
        closingFromAppPathRef.current = currentAppPathRef.current;
        const nextTab = pickCloseFallback(remaining, current[idx], idx);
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
      const next = [...prev];
      next[idx] = { ...prev[idx], key: `tab-${prev[idx].id}-${++reloadSeqRef.current}` };
      return next;
    });
  }, []);

  const closeOtherTabs = useCallback(
    (keepModuleId: string) => {
      const current = renderedTabsRef.current;
      const kept = current.find((t) => t.id === keepModuleId);
      if (!kept || current.length <= 1) return;
      setTabs([{ ...kept, openerTabId: null }]);
      if (workspaceLocRef.current?.moduleId && workspaceLocRef.current.moduleId !== keepModuleId) {
        closingFromAppPathRef.current = currentAppPathRef.current;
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
        closingFromAppPathRef.current = currentAppPathRef.current;
        navigate(current[idx].appPath, { replace: true });
      }
    },
    [navigate],
  );

  const closeAllTabs = useCallback(() => {
    if (renderedTabsRef.current.length === 0) return;
    setTabs([]);
    if (workspaceLocRef.current !== null) {
      closingFromAppPathRef.current = currentAppPathRef.current;
      navigate(resolveValidCentralPath(), { replace: true });
    }
  }, [navigate, resolveValidCentralPath]);

  const findOpenModule = useCallback(
    (moduleId: string): SyncedUiModule | null =>
      (tabbed ? renderedTabsRef.current : effectiveStackRef.current).find((f) => f.mod.id === moduleId)?.mod ?? null,
    [tabbed],
  );

  // Unified workspace keyboard shortcuts (desktop tabs + non-tabbed Cmd/Ctrl+,).
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (!tabbed) {
        if (workspaceLocRef.current && (e.metaKey || e.ctrlKey) && !e.altKey && e.key === ',') {
          e.preventDefault();
          clearStack();
          navigate('/central/detail');
        }
        return;
      }
      if (e.ctrlKey && !e.altKey && !e.metaKey && (e.key === 'Tab' || e.key === 'PageDown' || e.key === 'PageUp')) {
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
        if (nextIdx === 0) activateCentralTab();
        else activateTab(ring[nextIdx]);
        return;
      }
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
      if (e.key.toLowerCase() === 'w' && !e.shiftKey) {
        e.preventDefault();
        const activeId = workspaceLocRef.current?.moduleId;
        if (activeId && renderedTabsRef.current.some((t) => t.id === activeId)) closeTab(activeId);
      } else if (e.key === ',') {
        e.preventDefault();
        activateCentralTab('/central/detail');
      } else if (!e.shiftKey && e.key >= '1' && e.key <= '9') {
        e.preventDefault();
        const num = Number(e.key);
        const curTabs = renderedTabsRef.current;
        if (num === 1) activateCentralTab();
        else if (num === 9) {
          const last = curTabs[curTabs.length - 1];
          if (last) activateTab(last.id);
          else activateCentralTab();
        } else if (curTabs[num - 2]) {
          activateTab(curTabs[num - 2].id);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [tabbed, activateCentralTab, activateTab, closeTab, clearStack, navigate]);

  return {
    frames,
    tabs: renderedTabs,
    activeTabId,
    openTabMod,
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
    replaceRootFrame,
    syncFrameSubPath,
    findOpenModule,
  };
}
