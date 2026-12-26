import type { NovelStreamEvent } from './types';

export async function novelRpc<T>(payload: Record<string, unknown>): Promise<T> {
  const resp = await fetch('/api/novel/rpc', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(payload),
  });
  const text = await resp.text();
  let parsed: { ok?: boolean; data?: unknown; error?: string } | null = null;
  if (text) {
    try {
      parsed = JSON.parse(text) as { ok?: boolean; data?: unknown; error?: string };
    } catch {
      throw new Error(text || `HTTP ${resp.status}`);
    }
  }
  if (!resp.ok || parsed?.error) {
    throw new Error(parsed?.error || `HTTP ${resp.status}`);
  }
  return (parsed?.data ?? parsed) as T;
}

function subscribeNovelStream(
  url: string,
  onEvent: (event: NovelStreamEvent) => void,
): () => void {
  if (typeof EventSource === 'undefined') {
    return () => {};
  }
  let closed = false;
  let retryDelayMs = 1000;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let source: EventSource | null = null;

  const connect = () => {
    if (closed) return;
    const es = new EventSource(url);
    source = es;
    es.onopen = () => {
      retryDelayMs = 1000;
    };
    es.onmessage = (ev: MessageEvent) => {
      if (typeof ev.data !== 'string' || !ev.data) return;
      try {
        onEvent(JSON.parse(ev.data) as NovelStreamEvent);
      } catch {
        // Ignore malformed SSE frame.
      }
    };
    es.onerror = () => {
      if (closed || es.readyState !== EventSource.CLOSED) return;
      es.close();
      if (source === es) source = null;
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
    source?.close();
    source = null;
  };
}

export function subscribeNovelCatalogStream(
  onEvent: (event: NovelStreamEvent) => void,
): () => void {
  return subscribeNovelStream('/api/novel/stream', onEvent);
}

export function subscribeNovelDetailStream(
  novelId: string,
  onEvent: (event: NovelStreamEvent) => void,
): () => void {
  return subscribeNovelStream(`/api/novel/stream?novel_id=${encodeURIComponent(novelId)}`, onEvent);
}

export function subscribeNovelSaveStream(
  saveId: string,
  onEvent: (event: NovelStreamEvent) => void,
): () => void {
  return subscribeNovelStream(`/api/novel/stream?save_id=${encodeURIComponent(saveId)}`, onEvent);
}
