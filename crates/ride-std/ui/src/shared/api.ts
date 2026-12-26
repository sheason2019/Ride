//! Direct same-origin HTTP/SSE transport for `ride-std-chat`'s WASIp3 HTTP handler.

import type { MiniAppEntry, PeerStreamPayload } from './types';

async function parseJsonResponse<T>(resp: Response, url: string): Promise<T> {
  const text = await resp.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      if (!resp.ok) {
        throw new Error(text);
      }
      throw new Error(`invalid JSON response from ${url}`);
    }
  }
  if (!resp.ok) {
    const errMsg =
      typeof parsed === 'object' &&
      parsed !== null &&
      'error' in parsed &&
      typeof (parsed as { error?: unknown }).error === 'string'
        ? (parsed as { error: string }).error
        : text || `HTTP ${resp.status}`;
    throw new Error(errMsg);
  }
  return parsed as T;
}

async function postJson<T>(url: string, request: unknown): Promise<T> {
  const resp = await fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(request),
  });
  return parseJsonResponse<T>(resp, url);
}

export function peerRpc<T = unknown>(request: unknown): Promise<T> {
  return postJson<T>('/api/peer/rpc', request);
}

export function configRpc<T = unknown>(request: unknown): Promise<T> {
  return postJson<T>('/api/config/rpc', request);
}

export async function fetchMiniApps(): Promise<MiniAppEntry[]> {
  const url = '/api/miniapps';
  const resp = await fetch(url, { method: 'GET' });
  const data = await parseJsonResponse<{ miniapps?: unknown } | null>(resp, url);
  if (!Array.isArray(data?.miniapps)) {
    throw new Error('miniapps response missing `miniapps` array');
  }
  return data.miniapps as MiniAppEntry[];
}

export function makeMiniAppRoute(moduleId: string, path = '/'): string {
  const trimmed = path.trim().replace(/^#/, '').trim();
  const qIdx = trimmed.indexOf('?');
  const rawPath = qIdx < 0 ? trimmed : trimmed.slice(0, qIdx);
  const rawQuery = qIdx < 0 ? '' : trimmed.slice(qIdx);
  const normPath = !rawPath || rawPath === '/' ? '/' : rawPath.startsWith('/') ? rawPath : `/${rawPath}`;
  const queryPart = rawQuery === '?' ? '' : rawQuery;
  const encodedId = encodeURIComponent(moduleId);
  const base = normPath === '/' ? `/m/${encodedId}` : `/m/${encodedId}${normPath}`;
  return `${base}${queryPart}`;
}

export function subscribePeerStream(
  onMessage: (payload: PeerStreamPayload, reconnected: boolean) => void,
): () => void {
  if (typeof EventSource === 'undefined') {
    return () => {};
  }
  let closed = false;
  let openedOnce = false;
  let pendingReconnect = false;
  let retryDelayMs = 1000;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let source: EventSource | null = null;

  const connect = () => {
    if (closed) return;
    const es = new EventSource('/api/peer/stream');
    source = es;

    es.onopen = () => {
      retryDelayMs = 1000;
      if (openedOnce) {
        pendingReconnect = true;
      } else {
        openedOnce = true;
      }
    };

    es.onmessage = (ev: MessageEvent) => {
      if (typeof ev.data !== 'string' || !ev.data) return;
      let payload: PeerStreamPayload;
      try {
        payload = JSON.parse(ev.data) as PeerStreamPayload;
      } catch {
        return;
      }
      const reconnected = pendingReconnect;
      pendingReconnect = false;
      onMessage(payload, reconnected);
    };

    es.onerror = () => {
      if (closed || es.readyState !== EventSource.CLOSED) return;
      es.close();
      if (source === es) source = null;
      pendingReconnect = openedOnce;
      if (retryTimer !== null) clearTimeout(retryTimer);
      retryTimer = setTimeout(() => {
        retryTimer = null;
        connect();
      }, retryDelayMs);
      retryDelayMs = Math.min(retryDelayMs * 2, 5000);
    };
  };

  connect();

  return () => {
    closed = true;
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
    if (source) {
      source.close();
      source = null;
    }
  };
}

export function isDirectMediaUrl(url: string): boolean {
  const trimmed = url.trim();
  return (
    trimmed.startsWith('http://') ||
    trimmed.startsWith('https://') ||
    trimmed.startsWith('data:') ||
    trimmed.startsWith('blob:') ||
    trimmed.startsWith('/api/media/')
  );
}

/**
 * Formats a same-origin HTTP URL (`/api/media/<scope>/<path>`) for a module media handle.
 */
export function resolveMediaUrl(
  scope: string | null | undefined,
  handleOrUrl: string | null | undefined,
): string {
  const raw = handleOrUrl?.trim();
  if (!raw) return '';
  if (isDirectMediaUrl(raw)) return raw;
  if (!scope) return '';
  const stripped = raw.startsWith('asset:') ? raw.slice('asset:'.length) : raw;
  const rel = stripped.replace(/^\/+/, '');
  if (!rel) return '';
  const encodedPath = rel
    .split('/')
    .filter(Boolean)
    .map(encodeURIComponent)
    .join('/');
  return `/api/media/${encodeURIComponent(scope)}/${encodedPath}`;
}
