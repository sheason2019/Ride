import type { RideThemeSnapshot } from './types';

export interface SandboxInitPayload {
  type: 'ride:init';
  bundle: string;
  module: string;
  capabilities: string[];
  themeSnapshot: RideThemeSnapshot;
  locale: string;
}

export interface SandboxRpcRequest {
  id: number;
  kind: string;
  payload: unknown;
}

export interface SandboxRpcResponse {
  id: number;
  ok: boolean;
  result?: unknown;
  error?: string;
}

/**
 * Host-side L2 sandbox iframe MessageChannel handshake helper.
 * Transfers `port2` once on iframe load and enforces capability allowlists.
 */
export function attachSandboxChannel(opts: {
  iframe: HTMLIFrameElement;
  bundle: string;
  module: string;
  capabilities: string[];
  themeSnapshot: RideThemeSnapshot;
  locale: string;
  onRequest: (req: SandboxRpcRequest) => Promise<unknown>;
}): {
  pushTheme: (snapshot: RideThemeSnapshot) => void;
  dispose: () => void;
} {
  const channel = new MessageChannel();
  const allowed = new Set(opts.capabilities);

  channel.port1.onmessage = async (event: MessageEvent<SandboxRpcRequest>) => {
    const req = event.data;
    if (!req || typeof req.id !== 'number') return;
    if (req.kind === 'ext:http' && !allowed.has('ext_http:self') && !allowed.has('ext_http:*')) {
      channel.port1.postMessage({
        id: req.id,
        ok: false,
        error: `capability denied for module ${opts.module}`,
      } satisfies SandboxRpcResponse);
      return;
    }
    try {
      const result = await opts.onRequest(req);
      channel.port1.postMessage({ id: req.id, ok: true, result } satisfies SandboxRpcResponse);
    } catch (err) {
      channel.port1.postMessage({
        id: req.id,
        ok: false,
        error: err instanceof Error ? err.message : String(err),
      } satisfies SandboxRpcResponse);
    }
  };

  const initPayload: SandboxInitPayload = {
    type: 'ride:init',
    bundle: opts.bundle,
    module: opts.module,
    capabilities: opts.capabilities,
    themeSnapshot: opts.themeSnapshot,
    locale: opts.locale,
  };

  opts.iframe.contentWindow?.postMessage(initPayload, '*', [channel.port2]);

  return {
    pushTheme(snapshot) {
      channel.port1.postMessage({ type: 'ride:theme', snapshot });
    },
    dispose() {
      channel.port1.close();
    },
  };
}
