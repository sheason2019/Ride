import { vi } from 'vitest';
import type { ClientSnapshot, ClientStreamPayload } from '../../shared/types';

export interface MockStreamHandle {
  emit: (payload: ClientStreamPayload) => void;
  reconnect: () => void;
  restore: () => void;
}

class FakeEventSource {
  static instances: FakeEventSource[] = [];
  url: string;
  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  closed = false;

  constructor(url: string) {
    this.url = url;
    FakeEventSource.instances.push(this);
    queueMicrotask(() => {
      if (!this.closed) {
        this.onopen?.(new Event('open'));
        onSourceConnect?.(this);
      }
    });
  }

  emit(payload: ClientStreamPayload) {
    if (this.closed) return;
    this.onmessage?.(new MessageEvent('message', { data: JSON.stringify(payload) }));
  }

  triggerReconnect() {
    if (this.closed) return;
    this.onopen?.(new Event('open'));
  }

  close() {
    this.closed = true;
  }
}

let onSourceConnect: ((src: FakeEventSource) => void) | null = null;
let origFetch: typeof globalThis.fetch | undefined;
let origEventSource: typeof globalThis.EventSource | undefined;

export function installHttpApiMock(opts: {
  onRpc: (request: Record<string, unknown>, url: string) => Promise<unknown>;
  initialStream?: ClientStreamPayload[];
  onStreamConnect?: (emit: (payload: ClientStreamPayload) => void, reconnect: () => void) => void;
  autoHydrateSnapshot?: boolean;
}): MockStreamHandle {
  if (origFetch === undefined) origFetch = globalThis.fetch;
  if (origEventSource === undefined) origEventSource = globalThis.EventSource;
  FakeEventSource.instances = [];

  const broadcast = (payload: ClientStreamPayload) => {
    for (const src of FakeEventSource.instances) {
      src.emit(payload);
    }
  };
  const triggerReconnectAll = () => {
    for (const src of FakeEventSource.instances) {
      src.triggerReconnect();
    }
  };

  onSourceConnect = (src) => {
    for (const payload of opts.initialStream ?? []) {
      src.emit(payload);
    }
    opts.onStreamConnect?.(
      (payload) => src.emit(payload),
      () => src.triggerReconnect(),
    );
    if (opts.autoHydrateSnapshot) {
      void Promise.resolve(opts.onRpc({ op: 'snapshot' }, '/api/client/rpc'))
        .then((snap) => {
          const s = snap as ClientSnapshot | null;
          if (!s || typeof s !== 'object' || !('agents' in s)) return;
          src.emit({ type: 'agents', data: s.agents ?? [] });
          src.emit({ type: 'models', data: s.models ?? [] });
          src.emit({ type: 'commands', data: s.commands ?? [] });
          if (s.chrome_slots) src.emit({ type: 'chrome', data: s.chrome_slots });
          src.emit({
            type: 'conversation_step',
            selected: s.selected ?? null,
            step: 'Whole',
            live: s.live_state ?? {
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
              inbox: [],
            },
          });
        })
        .catch(() => {});
    }
  };

  globalThis.EventSource = FakeEventSource as unknown as typeof EventSource;
  globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input.toString();
    const req = init?.body ? (JSON.parse(String(init.body)) as Record<string, unknown>) : {};
    try {
      const result = await opts.onRpc(req, url);
      if (url === '/api/client/rpc' && req.op === 'select' && typeof req.agent_id === 'string') {
        const live = await opts
          .onRpc({ op: 'live_state' }, '/api/client/rpc')
          .catch(() => null);
        if (live && typeof live === 'object' && 'row_count' in (live as Record<string, unknown>)) {
          broadcast({
            type: 'conversation_step',
            selected: req.agent_id,
            step: 'Whole',
            live: live as ClientSnapshot['live_state'],
          });
        }
      }
      if (url === '/api/client/rpc' && req.op === 'unselect') {
        broadcast({
          type: 'conversation_step',
          selected: null,
          step: 'Whole',
          live: { busy: false, state_label: null, started: false, row_count: 0, inbox: [] },
        });
      }
      return new Response(JSON.stringify(result ?? null), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      return new Response(JSON.stringify({ error: message }), {
        status: 500,
        headers: { 'Content-Type': 'application/json' },
      });
    }
  }) as unknown as typeof fetch;

  return {
    emit: broadcast,
    reconnect: triggerReconnectAll,
    restore: () => {
      onSourceConnect = null;
      FakeEventSource.instances = [];
      if (origFetch !== undefined) globalThis.fetch = origFetch;
      if (origEventSource !== undefined) globalThis.EventSource = origEventSource;
    },
  };
}
