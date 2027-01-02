export function normalizeRoutePath(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed || trimmed === '/') return '/';
  return trimmed.startsWith('/') ? trimmed : `/${trimmed}`;
}

export function normalizeRouteSubPath(raw: string | undefined): string {
  const stripped = (raw ?? '').trim().replace(/^#/, '').trim();
  if (!stripped || stripped === '/') return '/';
  const qIdx = stripped.indexOf('?');
  const pathPart = normalizeRoutePath(qIdx < 0 ? stripped : stripped.slice(0, qIdx));
  const rawQuery = qIdx < 0 ? '' : stripped.slice(qIdx);
  const queryPart = rawQuery === '?' ? '' : rawQuery;
  return `${pathPart}${queryPart}`;
}

export function makeModuleAppPath(id: string, routePath = '/'): string {
  const subPath = normalizeRouteSubPath(routePath);
  const qIdx = subPath.indexOf('?');
  const pathPart = qIdx < 0 ? subPath : subPath.slice(0, qIdx);
  const queryPart = qIdx < 0 ? '' : subPath.slice(qIdx);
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

export type CentralRoute =
  | { kind: 'list' }
  | { kind: 'detail' }
  | { kind: 'module'; moduleId: string; permission?: string; fromTrail?: string[] }
  | { kind: 'candidates' }
  | { kind: 'candidate-source'; sourceRef: string }
  | { kind: 'candidate-module'; moduleId: string }
  | { kind: 'about'; returnPath: string }
  | { kind: 'resources'; returnPath: string };

export type AppRoute =
  | { tier: 'root' }
  | { tier: 'central'; central: CentralRoute; canonicalPath: string }
  | { tier: 'workspace'; moduleId: string; pathOnly: string; subPath: string; appPath: string }
  | { tier: 'not-found'; rawPath: string };

export function formatCentralRoute(route: CentralRoute): string {
  switch (route.kind) {
    case 'list':
      return '/central';
    case 'detail':
      return '/central/detail';
    case 'module': {
      const params = new URLSearchParams();
      if (route.permission) params.set('permission', route.permission);
      for (const item of route.fromTrail?.slice(-16) ?? []) {
        if (item) params.append('from', item);
      }
      const qs = params.toString();
      return `/central/modules/${encodeURIComponent(route.moduleId)}${qs ? `?${qs}` : ''}`;
    }
    case 'candidates':
      return '/central/candidates';
    case 'candidate-source':
      return `/central/candidates/sources/${encodeURIComponent(route.sourceRef)}`;
    case 'candidate-module':
      return `/central/candidates/modules/${encodeURIComponent(route.moduleId)}`;
    case 'about': {
      const ret = route.returnPath && route.returnPath !== '/central' ? route.returnPath : '';
      return ret ? `/central/about?from=${encodeURIComponent(ret)}` : '/central/about';
    }
    case 'resources': {
      const ret = route.returnPath && route.returnPath !== '/central' ? route.returnPath : '';
      return ret ? `/central/resources?from=${encodeURIComponent(ret)}` : '/central/resources';
    }
  }
}

export function sanitizeCentralReturnPath(raw: string | null | undefined): string {
  const trimmed = raw?.trim();
  if (!trimmed) return '/central';
  const parsed = parseAppPath(trimmed);
  if (
    parsed.tier === 'central' &&
    parsed.central.kind !== 'about' &&
    parsed.central.kind !== 'resources'
  ) {
    return parsed.canonicalPath;
  }
  return '/central';
}

export function parentCentralPath(route: CentralRoute): string {
  switch (route.kind) {
    case 'list':
    case 'detail':
      return '/central';
    case 'module': {
      if (route.fromTrail && route.fromTrail.length > 0) {
        const prevId = route.fromTrail[route.fromTrail.length - 1];
        const rest = route.fromTrail.slice(0, -1);
        return formatCentralRoute({
          kind: 'module',
          moduleId: prevId,
          ...(rest.length > 0 ? { fromTrail: rest } : {}),
        });
      }
      return '/central/detail';
    }
    case 'candidates':
      return '/central/detail';
    case 'candidate-source':
    case 'candidate-module':
      return '/central/candidates';
    case 'about':
    case 'resources':
      return sanitizeCentralReturnPath(route.returnPath);
  }
}

export function parseAppRoute(pathname: string, search = ''): AppRoute {
  const cleanSearch =
    search && search !== '?' ? (search.startsWith('?') ? search : `?${search}`) : '';
  const pathPart = normalizeRoutePath(pathname || '/');
  if (pathPart === '/') {
    return { tier: 'root' };
  }
  if (pathPart === '/central') {
    return { tier: 'central', central: { kind: 'list' }, canonicalPath: '/central' };
  }
  if (pathPart === '/central/detail' || pathPart === '/settings' || pathPart === '/settings/modules') {
    return { tier: 'central', central: { kind: 'detail' }, canonicalPath: '/central/detail' };
  }
  if (pathPart === '/central/candidates') {
    return {
      tier: 'central',
      central: { kind: 'candidates' },
      canonicalPath: '/central/candidates',
    };
  }
  if (pathPart.startsWith('/central/candidates/sources/')) {
    const rawRef = pathPart.slice('/central/candidates/sources/'.length);
    if (!rawRef || rawRef.includes('/')) {
      return { tier: 'not-found', rawPath: `${pathPart}${cleanSearch}` };
    }
    const central: CentralRoute = {
      kind: 'candidate-source',
      sourceRef: safeDecodeUriComponent(rawRef),
    };
    return { tier: 'central', central, canonicalPath: formatCentralRoute(central) };
  }
  if (pathPart.startsWith('/central/candidates/modules/')) {
    const rawId = pathPart.slice('/central/candidates/modules/'.length);
    if (!rawId || rawId.includes('/')) {
      return { tier: 'not-found', rawPath: `${pathPart}${cleanSearch}` };
    }
    const central: CentralRoute = {
      kind: 'candidate-module',
      moduleId: safeDecodeUriComponent(rawId),
    };
    return { tier: 'central', central, canonicalPath: formatCentralRoute(central) };
  }
  if (pathPart === '/central/about') {
    const params = new URLSearchParams(cleanSearch.slice(1));
    const central: CentralRoute = {
      kind: 'about',
      returnPath: sanitizeCentralReturnPath(params.get('from')),
    };
    return { tier: 'central', central, canonicalPath: formatCentralRoute(central) };
  }
  if (pathPart === '/central/resources') {
    const params = new URLSearchParams(cleanSearch.slice(1));
    const central: CentralRoute = {
      kind: 'resources',
      returnPath: sanitizeCentralReturnPath(params.get('from')),
    };
    return { tier: 'central', central, canonicalPath: formatCentralRoute(central) };
  }
  if (pathPart.startsWith('/central/modules/')) {
    const rawId = pathPart.slice('/central/modules/'.length);
    if (!rawId) {
      return { tier: 'central', central: { kind: 'detail' }, canonicalPath: '/central/detail' };
    }
    if (rawId.includes('/')) {
      return { tier: 'not-found', rawPath: `${pathPart}${cleanSearch}` };
    }
    const params = new URLSearchParams(cleanSearch.slice(1));
    const permission = params.get('permission')?.trim() || undefined;
    const moduleId = safeDecodeUriComponent(rawId);
    const fromTrail = params
      .getAll('from')
      .map((s) => safeDecodeUriComponent(s.trim()))
      .filter(Boolean);
    const central: CentralRoute = {
      kind: 'module',
      moduleId,
      ...(permission ? { permission } : {}),
      ...(fromTrail.length > 0 ? { fromTrail } : {}),
    };
    return { tier: 'central', central, canonicalPath: formatCentralRoute(central) };
  }
  if (pathPart.startsWith('/m/')) {
    const parsed = parseWorkspaceLocation(pathPart, cleanSearch);
    if (parsed) {
      return {
        tier: 'workspace',
        ...parsed,
        appPath: makeModuleAppPath(parsed.moduleId, parsed.subPath),
      };
    }
  }
  return { tier: 'not-found', rawPath: `${pathPart}${cleanSearch}` };
}

export function parseAppPath(rawTarget: string): AppRoute {
  const trimmed = rawTarget.trim().replace(/^#/, '').trim();
  const qIdx = trimmed.indexOf('?');
  const pathPart = qIdx < 0 ? trimmed : trimmed.slice(0, qIdx);
  const searchPart = qIdx < 0 ? '' : trimmed.slice(qIdx);
  return parseAppRoute(pathPart, searchPart);
}

