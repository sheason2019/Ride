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

export function formatEntryLabel(moduleId: string): string {
  const lastSegment = moduleId.split('/').filter(Boolean).pop() ?? moduleId;
  return lastSegment;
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
  | { kind: 'central'; openDetail?: boolean; moduleId?: string }
  | { kind: 'module'; appPath: string }
  | null {
  const raw = targetRoute.trim();
  if (!raw || raw === '/' || raw === '/central') {
    return { kind: 'central' };
  }
  if (raw === '/central/detail' || raw === '/settings' || raw === '/settings/modules') {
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
  if (raw.startsWith('/m/')) {
    const qIdx = raw.indexOf('?');
    const pathPart = qIdx < 0 ? raw : raw.slice(0, qIdx);
    const searchPart = qIdx < 0 ? '' : raw.slice(qIdx);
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
