import { normalizeGuestSubPath } from '@ride/sdk';
import type { ModuleUiPlacement, SyncedUiModule } from './hostTypes';

export type ModuleRouteKey = `mod:${string}:${string}`;
export type NavDestination = ModuleRouteKey | `mod:${string}`;

export interface ResolvedModuleRoute {
  key: ModuleRouteKey;
  appPath: string;
  id: string;
  path: string;
  title: string;
  titleI18n?: Record<string, string> | null;
  placement: ModuleUiPlacement;
  icon?: string | null;
  order: number;
  isDefault: boolean;
  mod: SyncedUiModule;
}

export function normalizeRoutePath(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed || trimmed === '/') return '/';
  return trimmed.startsWith('/') ? trimmed : `/${trimmed}`;
}

export function makeModuleRouteKey(id: string, routePath: string): ModuleRouteKey {
  return `mod:${id}:${normalizeRoutePath(routePath)}`;
}

export function makeModuleAppPath(id: string, routePath: string): string {
  const cleanSubPath = normalizeGuestSubPath(routePath);
  const qIdx = cleanSubPath.indexOf('?');
  const pathPart = qIdx < 0 ? cleanSubPath : cleanSubPath.slice(0, qIdx);
  const queryPart = qIdx < 0 ? '' : cleanSubPath.slice(qIdx);
  const encodedId = encodeURIComponent(id);
  const base = pathPart === '/' ? `/m/${encodedId}` : `/m/${encodedId}${pathPart}`;
  return `${base}${queryPart}`;
}

export function safeDecodeUriComponent(raw: string): string {
  try {
    return decodeURIComponent(raw);
  } catch {
    return raw;
  }
}

export function parseWorkspaceLocation(
  pathname: string,
  search = '',
): { moduleId: string; pathOnly: string; subPath: string } | null {
  if (!pathname.startsWith('/m/')) return null;
  const rest = pathname.slice(3);
  if (!rest) return null;
  const slashIdx = rest.indexOf('/');
  const rawId = slashIdx < 0 ? rest : rest.slice(0, slashIdx);
  if (!rawId) return null;
  const moduleId = safeDecodeUriComponent(rawId);
  const pathOnly = slashIdx < 0 ? '/' : normalizeRoutePath(rest.slice(slashIdx));
  const cleanSearch =
    search && search !== '?' ? (search.startsWith('?') ? search : `?${search}`) : '';
  return {
    moduleId,
    pathOnly,
    subPath: `${pathOnly}${cleanSearch}`,
  };
}

export function makeAppPathFromNav(
  nav: NavDestination,
  allRoutes: ResolvedModuleRoute[],
): string | null {
  const match = findActiveModuleRoute(nav, allRoutes);
  if (match) return match.appPath;
  const parsed = parseModuleNavKey(nav);
  if (parsed) return makeModuleAppPath(parsed.id, parsed.path ?? '/');
  return null;
}

export function matchNavForWorkspaceLocation(
  moduleId: string,
  pathOnly: string,
  allRoutes: ResolvedModuleRoute[],
): NavDestination {
  const modRoutes = allRoutes.filter((r) => r.id === moduleId);
  const exact = modRoutes.find((r) => r.path === pathOnly);
  if (exact) return exact.key;
  const prefixMatches = modRoutes
    .filter((r) => r.path !== '/' && pathOnly.startsWith(`${r.path}/`))
    .sort((a, b) => b.path.length - a.path.length);
  if (prefixMatches.length > 0) return prefixMatches[0].key;
  const root = modRoutes.find((r) => r.path === '/');
  if (root) return root.key;
  return modRoutes[0]?.key ?? makeModuleRouteKey(moduleId, pathOnly);
}

export function resolveModuleByTarget(
  target: string,
  uiModules: SyncedUiModule[],
): SyncedUiModule | null {
  const trimmed = target.trim();
  if (trimmed.startsWith('interface:')) {
    const iface = trimmed.slice('interface:'.length);
    const matches = uiModules.filter((m) =>
      (m.provides ?? []).some((p) => p === iface || p.startsWith(`${iface}@`)),
    );
    return matches.length === 1 ? matches[0] : null;
  }
  return uiModules.find((m) => m.id === trimmed) ?? null;
}

export function resolveLocalizedTitle(
  title: string,
  titleI18n: Record<string, string> | null | undefined,
  locale: string,
): string {
  if (!titleI18n) return title;
  const trimmed = locale.trim();
  if (trimmed && titleI18n[trimmed]) {
    return titleI18n[trimmed];
  }
  const base = trimmed.split(/[-_]/)[0];
  if (base && titleI18n[base]) {
    return titleI18n[base];
  }
  return title;
}

export function compareResolvedRoutes(a: ResolvedModuleRoute, b: ResolvedModuleRoute): number {
  if (a.order !== b.order) return a.order - b.order;
  if (a.id !== b.id) return a.id < b.id ? -1 : 1;
  if (a.path !== b.path) return a.path < b.path ? -1 : 1;
  return 0;
}

export function collectSortedModuleRoutes(
  uiModules: SyncedUiModule[],
  placement?: ModuleUiPlacement,
): ResolvedModuleRoute[] {
  const routes: ResolvedModuleRoute[] = [];
  for (const mod of uiModules) {
    for (const r of mod.ui.routes) {
      if (placement && r.placement !== placement) continue;
      const path = normalizeRoutePath(r.path);
      routes.push({
        key: makeModuleRouteKey(mod.id, path),
        appPath: makeModuleAppPath(mod.id, path),
        id: mod.id,
        path,
        title: r.title,
        titleI18n: r.title_i18n,
        placement: r.placement,
        icon: r.icon,
        order: r.order ?? 100,
        isDefault: Boolean(r.is_default),
        mod,
      });
    }
  }
  return routes.sort(compareResolvedRoutes);
}

export function parseModuleNavKey(nav: NavDestination): {
  id: string;
  path?: string;
} | null {
  if (!nav.startsWith('mod:')) return null;
  const rest = nav.slice(4);
  const sepIdx = rest.indexOf(':/');
  if (sepIdx < 0) {
    return { id: rest };
  }
  return {
    id: rest.slice(0, sepIdx),
    path: normalizeRoutePath(rest.slice(sepIdx + 1)),
  };
}

export function findActiveModuleRoute(
  activeNav: NavDestination,
  sidebarRoutes: ResolvedModuleRoute[],
): ResolvedModuleRoute | null {
  const parsed = parseModuleNavKey(activeNav);
  if (!parsed) return null;
  if (parsed.path !== undefined) {
    return sidebarRoutes.find((r) => r.id === parsed.id && r.path === parsed.path) ?? null;
  }
  return sidebarRoutes.find((r) => r.id === parsed.id) ?? null;
}

export function electDefaultRoute(opts: {
  sidebarRoutes: ResolvedModuleRoute[];
  settingsRoutes?: ResolvedModuleRoute[];
  rememberedRoute: NavDestination | null;
}): NavDestination | null {
  const { sidebarRoutes, settingsRoutes = [], rememberedRoute } = opts;
  const allRoutes = [...sidebarRoutes, ...settingsRoutes];

  if (rememberedRoute && rememberedRoute.startsWith('mod:')) {
    const exact = findActiveModuleRoute(rememberedRoute, allRoutes);
    if (exact) return exact.key;
    const parsed = parseModuleNavKey(rememberedRoute);
    if (parsed) {
      const sameMod = allRoutes.find((r) => r.id === parsed.id);
      if (sameMod) return sameMod.key;
    }
  }

  const flaggedDefault = sidebarRoutes.find((r) => r.isDefault);
  if (flaggedDefault) return flaggedDefault.key;

  if (sidebarRoutes.length > 0) return sidebarRoutes[0].key;
  if (settingsRoutes.length > 0) return settingsRoutes[0].key;

  return null;
}

export function resolveAppRouteTarget(
  targetRoute: string,
  sidebarRoutes: ResolvedModuleRoute[],
  settingsRoutes: ResolvedModuleRoute[],
  defaultNav: NavDestination | null,
):
  | { kind: 'central'; openDetail?: boolean; moduleId?: string }
  | { kind: 'nav'; nav: NavDestination; appPath: string }
  | null {
  const raw = targetRoute.trim();
  const allRoutes = [...sidebarRoutes, ...settingsRoutes];
  if (!raw || raw === '/') {
    if (defaultNav) {
      const appPath = makeAppPathFromNav(defaultNav, allRoutes);
      if (appPath) return { kind: 'nav', nav: defaultNav, appPath };
    }
    return { kind: 'central' };
  }
  if (raw === '/central') {
    return { kind: 'central' };
  }
  if (raw === '/central/detail' || raw === '/settings/modules') {
    return { kind: 'central', openDetail: true };
  }
  if (raw.startsWith('/central/modules/')) {
    const rawModId = raw.slice('/central/modules/'.length);
    if (rawModId) {
      return {
        kind: 'central',
        openDetail: true,
        moduleId: safeDecodeUriComponent(rawModId),
      };
    }
    return { kind: 'central', openDetail: true };
  }
  if (raw === '/settings') {
    if (settingsRoutes.length > 0) {
      return {
        kind: 'nav',
        nav: settingsRoutes[0].key,
        appPath: settingsRoutes[0].appPath,
      };
    }
    return { kind: 'central', openDetail: true };
  }
  if (raw.startsWith('/m/')) {
    const qIdx = raw.indexOf('?');
    const pathOnlyRaw = qIdx < 0 ? raw : raw.slice(0, qIdx);
    const queryPart = qIdx < 0 ? '' : raw.slice(qIdx);
    const rest = pathOnlyRaw.slice(3);
    const slashIdx = rest.indexOf('/');
    const rawTarget = slashIdx < 0 ? rest : rest.slice(0, slashIdx);
    const rawSubPath = slashIdx < 0 ? '/' : `/${rest.slice(slashIdx + 1)}`;
    if (rawTarget) {
      const target = safeDecodeUriComponent(rawTarget);
      const cleanPathOnly = normalizeRoutePath(rawSubPath);
      const subPathWithQuery = `${cleanPathOnly}${queryPart === '?' ? '' : queryPart}`;
      const iface = target.startsWith('interface:') ? target.slice('interface:'.length) : null;
      const matchesMod = (r: ResolvedModuleRoute) =>
        iface
          ? (r.mod.provides ?? []).some((p) => p === iface || p.startsWith(`${iface}@`))
          : r.id === target;
      const matchIn = (routes: ResolvedModuleRoute[]) =>
        routes.find((r) => matchesMod(r) && r.path === cleanPathOnly) ??
        routes.find(
          (r) => matchesMod(r) && r.path !== '/' && cleanPathOnly.startsWith(`${r.path}/`),
        ) ??
        routes.find((r) => matchesMod(r));
      const matched = matchIn(sidebarRoutes) ?? matchIn(settingsRoutes);
      if (matched) {
        return {
          kind: 'nav',
          nav: matched.key,
          appPath: makeModuleAppPath(matched.id, subPathWithQuery),
        };
      }
    }
  }
  return null;
}
