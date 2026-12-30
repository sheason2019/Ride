export function normalizeRoutePath(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed || trimmed === '/') return '/';
  return trimmed.startsWith('/') ? trimmed : `/${trimmed}`;
}

export function makeModuleAppPath(id: string, routePath = '/'): string {
  const trimmed = routePath.trim().replace(/^#/, '').trim();
  const qIdx = trimmed.indexOf('?');
  const pathPart = normalizeRoutePath(qIdx < 0 ? trimmed : trimmed.slice(0, qIdx));
  const rawQuery = qIdx < 0 ? '' : trimmed.slice(qIdx);
  const queryPart = rawQuery === '?' ? '' : rawQuery;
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

export function resolveAppRouteTarget(
  targetRoute: string,
):
  | { kind: 'central'; openDetail?: boolean; moduleId?: string; permission?: string }
  | { kind: 'module'; appPath: string }
  | null {
  const raw = targetRoute.trim();
  const qIdx = raw.indexOf('?');
  const pathPart = qIdx < 0 ? raw : raw.slice(0, qIdx);
  const searchPart = qIdx < 0 ? '' : raw.slice(qIdx);
  const permissionParam = searchPart
    ? new URLSearchParams(searchPart.slice(1)).get('permission')?.trim() || undefined
    : undefined;
  if (!pathPart || pathPart === '/' || pathPart === '/central') {
    return { kind: 'central' };
  }
  if (pathPart === '/central/detail' || pathPart === '/settings' || pathPart === '/settings/modules') {
    return { kind: 'central', openDetail: true };
  }
  if (pathPart === '/central/about' || pathPart === '/central/resources') {
    return { kind: 'central' };
  }
  if (pathPart.startsWith('/central/modules/')) {
    const rawModId = pathPart.slice('/central/modules/'.length);
    if (rawModId) {
      return {
        kind: 'central',
        openDetail: true,
        moduleId: safeDecodeUriComponent(rawModId),
        ...(permissionParam ? { permission: permissionParam } : {}),
      };
    }
    return { kind: 'central', openDetail: true };
  }
  if (pathPart.startsWith('/m/')) {
    const parsed = parseWorkspaceLocation(pathPart, searchPart);
    if (parsed) {
      return {
        kind: 'module',
        appPath: makeModuleAppPath(parsed.moduleId, parsed.subPath),
      };
    }
  }
  return null;
}
