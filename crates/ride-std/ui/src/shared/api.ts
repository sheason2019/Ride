//! Direct same-origin HTTP/SSE client for `ride-std-chat`'s WASIp3 HTTP handler.

import type { ClientStreamPayload } from './types';

async function postJson<T>(url: string, request: unknown): Promise<T> {
  const resp = await fetch(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(request),
  });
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

export function clientRpc<T = unknown>(request: unknown): Promise<T> {
  return postJson<T>('/api/client/rpc', request);
}

export function configRpc<T = unknown>(request: unknown): Promise<T> {
  return postJson<T>('/api/config/rpc', request);
}

export function subscribeClientStream(
  onMessage: (payload: ClientStreamPayload, reconnected: boolean) => void,
): () => void {
  if (typeof EventSource === 'undefined') {
    return () => {};
  }
  const source = new EventSource('/api/client/stream');
  let openedOnce = false;
  let pendingReconnect = false;

  source.onopen = () => {
    if (openedOnce) {
      pendingReconnect = true;
    } else {
      openedOnce = true;
    }
  };

  source.onmessage = (ev: MessageEvent) => {
    if (typeof ev.data !== 'string' || !ev.data) return;
    let payload: ClientStreamPayload;
    try {
      payload = JSON.parse(ev.data) as ClientStreamPayload;
    } catch {
      return;
    }
    const reconnected = pendingReconnect;
    pendingReconnect = false;
    onMessage(payload, reconnected);
  };

  return () => {
    source.close();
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
