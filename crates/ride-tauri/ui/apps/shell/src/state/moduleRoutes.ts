import type { ModuleUiPlacement, SyncedUiModule } from '@ride/sdk';

export type ModuleRouteKey = `mod:${string}/${string}:${string}`;
export type NavDestination =
  | 'empty'
  | 'settings'
  | 'chat'
  | 'workspace'
  | ModuleRouteKey
  | `mod:${string}`;

export interface ResolvedModuleRoute {
  key: ModuleRouteKey;
  settingsTabKey: `ext:${string}/${string}:${string}`;
  appPath: string;
  bundle: string;
  module: string;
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

export function makeModuleRouteKey(
  bundle: string,
  module: string,
  routePath: string,
): ModuleRouteKey {
  return `mod:${bundle}/${module}:${normalizeRoutePath(routePath)}`;
}

export function makeModuleAppPath(bundle: string, module: string, routePath: string): string {
  const cleanPath = normalizeRoutePath(routePath);
  const b = encodeURIComponent(bundle);
  const m = encodeURIComponent(module);
  return cleanPath === '/' ? `/m/${b}/${m}` : `/m/${b}/${m}${cleanPath}`;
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
  if (a.bundle !== b.bundle) return a.bundle < b.bundle ? -1 : 1;
  if (a.module !== b.module) return a.module < b.module ? -1 : 1;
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
        key: makeModuleRouteKey(mod.bundle, mod.module, path),
        settingsTabKey: `ext:${mod.bundle}/${mod.module}:${path}`,
        appPath: makeModuleAppPath(mod.bundle, mod.module, path),
        bundle: mod.bundle,
        module: mod.module,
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

export function isLegacyRideStdActive(engineReady: boolean, uiModules: SyncedUiModule[]): boolean {
  if (!engineReady) return false;
  return !uiModules.some(
    (m) => m.bundle === 'ride-std' && m.ui.routes.some((r) => r.placement === 'sidebar'),
  );
}

export function parseModuleNavKey(nav: NavDestination): {
  bundle: string;
  module: string;
  path?: string;
} | null {
  if (!nav.startsWith('mod:')) return null;
  const rest = nav.slice(4);
  const slashIdx = rest.indexOf('/');
  if (slashIdx <= 0) return null;
  const bundle = rest.slice(0, slashIdx);
  const afterSlash = rest.slice(slashIdx + 1);
  const colonIdx = afterSlash.indexOf(':');
  if (colonIdx < 0) {
    return { bundle, module: afterSlash };
  }
  return {
    bundle,
    module: afterSlash.slice(0, colonIdx),
    path: normalizeRoutePath(afterSlash.slice(colonIdx + 1)),
  };
}

export function findActiveModuleRoute(
  activeNav: NavDestination,
  sidebarRoutes: ResolvedModuleRoute[],
): ResolvedModuleRoute | null {
  const parsed = parseModuleNavKey(activeNav);
  if (!parsed) return null;
  if (parsed.path !== undefined) {
    return (
      sidebarRoutes.find(
        (r) =>
          r.bundle === parsed.bundle &&
          r.module === parsed.module &&
          r.path === parsed.path,
      ) ?? null
    );
  }
  return (
    sidebarRoutes.find((r) => r.bundle === parsed.bundle && r.module === parsed.module) ?? null
  );
}

export function electDefaultRoute(opts: {
  sidebarRoutes: ResolvedModuleRoute[];
  rememberedRoute: NavDestination | null;
  legacyBridgeActive: boolean;
}): NavDestination {
  const { sidebarRoutes, rememberedRoute, legacyBridgeActive } = opts;

  if (rememberedRoute) {
    if (rememberedRoute.startsWith('mod:')) {
      const exact = findActiveModuleRoute(rememberedRoute, sidebarRoutes);
      if (exact) return exact.key;
      const parsed = parseModuleNavKey(rememberedRoute);
      if (parsed) {
        const sameMod = sidebarRoutes.find(
          (r) => r.bundle === parsed.bundle && r.module === parsed.module,
        );
        if (sameMod) return sameMod.key;
      }
    } else if (
      legacyBridgeActive &&
      (rememberedRoute === 'chat' || rememberedRoute === 'workspace')
    ) {
      return rememberedRoute;
    }
  }

  const flaggedDefault = sidebarRoutes.find((r) => r.isDefault);
  if (flaggedDefault) return flaggedDefault.key;

  if (legacyBridgeActive) return 'chat';

  if (sidebarRoutes.length > 0) return sidebarRoutes[0].key;

  return 'empty';
}

export function resolveAppRouteTarget(
  targetRoute: string,
  sidebarRoutes: ResolvedModuleRoute[],
  settingsRoutes: ResolvedModuleRoute[],
  legacyBridgeActive: boolean,
  defaultNav: NavDestination,
):
  | { kind: 'daemon' }
  | { kind: 'nav'; nav: NavDestination; settingsTab?: string }
  | null {
  const raw = targetRoute.trim();
  if (!raw || raw === '/') {
    return { kind: 'nav', nav: defaultNav };
  }
  if (raw === '/daemon') {
    return { kind: 'daemon' };
  }
  if (raw === '/settings') {
    return { kind: 'nav', nav: 'settings' };
  }
  if (raw === '/settings/bundles') {
    return { kind: 'nav', nav: 'settings', settingsTab: 'bundles' };
  }
  if (legacyBridgeActive && raw === '/chat') {
    return { kind: 'nav', nav: 'chat' };
  }
  if (legacyBridgeActive && raw === '/workspace') {
    return { kind: 'nav', nav: 'workspace' };
  }
  if (raw.startsWith('/m/')) {
    const rest = raw.slice(3);
    const parts = rest.split('/');
    if (parts.length >= 2 && parts[0] && parts[1]) {
      const bundle = decodeURIComponent(parts[0]);
      const mod = decodeURIComponent(parts[1]);
      const subPath = normalizeRoutePath(
        parts.length > 2 ? `/${parts.slice(2).join('/')}` : '/',
      );
      const sidebarMatch =
        sidebarRoutes.find(
          (r) => r.bundle === bundle && r.module === mod && r.path === subPath,
        ) ??
        (subPath === '/'
          ? sidebarRoutes.find((r) => r.bundle === bundle && r.module === mod)
          : undefined);
      if (sidebarMatch) {
        return { kind: 'nav', nav: sidebarMatch.key };
      }
      const settingsMatch =
        settingsRoutes.find(
          (r) => r.bundle === bundle && r.module === mod && r.path === subPath,
        ) ??
        (subPath === '/'
          ? settingsRoutes.find((r) => r.bundle === bundle && r.module === mod)
          : undefined);
      if (settingsMatch) {
        return {
          kind: 'nav',
          nav: 'settings',
          settingsTab: settingsMatch.settingsTabKey,
        };
      }
    }
  }
  return null;
}
