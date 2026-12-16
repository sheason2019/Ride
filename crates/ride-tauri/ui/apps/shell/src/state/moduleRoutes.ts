import type { ModuleUiPlacement, SyncedUiModule } from '@ride/sdk';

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
  const cleanPath = normalizeRoutePath(routePath);
  const encodedId = encodeURIComponent(id);
  return cleanPath === '/' ? `/m/${encodedId}` : `/m/${encodedId}${cleanPath}`;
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
  | { kind: 'daemon'; openDetail?: boolean }
  | { kind: 'nav'; nav: NavDestination }
  | null {
  const raw = targetRoute.trim();
  if (!raw || raw === '/') {
    return defaultNav ? { kind: 'nav', nav: defaultNav } : { kind: 'daemon' };
  }
  if (raw === '/daemon') {
    return { kind: 'daemon' };
  }
  if (raw === '/settings/bundles') {
    return { kind: 'daemon', openDetail: true };
  }
  if (raw === '/settings') {
    if (settingsRoutes.length > 0) {
      return { kind: 'nav', nav: settingsRoutes[0].key };
    }
    return { kind: 'daemon', openDetail: true };
  }
  if (raw.startsWith('/m/')) {
    const rest = raw.slice(3);
    const slashIdx = rest.indexOf('/');
    const rawTarget = slashIdx < 0 ? rest : rest.slice(0, slashIdx);
    const rawSubPath = slashIdx < 0 ? '/' : `/${rest.slice(slashIdx + 1)}`;
    if (rawTarget) {
      const target = decodeURIComponent(rawTarget);
      const subPath = normalizeRoutePath(rawSubPath);
      const iface = target.startsWith('interface:') ? target.slice('interface:'.length) : null;
      const matchesMod = (r: ResolvedModuleRoute) =>
        iface
          ? (r.mod.provides ?? []).some((p) => p === iface || p.startsWith(`${iface}@`))
          : r.id === target;
      const matchIn = (routes: ResolvedModuleRoute[]) =>
        routes.find((r) => matchesMod(r) && r.path === subPath) ??
        (subPath === '/' ? routes.find((r) => matchesMod(r)) : undefined);
      const matched = matchIn(sidebarRoutes) ?? matchIn(settingsRoutes);
      if (matched) {
        return { kind: 'nav', nav: matched.key };
      }
    }
  }
  return null;
}
