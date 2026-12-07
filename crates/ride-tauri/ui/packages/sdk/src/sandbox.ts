import type {
  PickedFileMeta,
  PlatformName,
  RideModuleContext,
  RideModuleSdk,
  RideThemeSnapshot,
} from './types';

export interface SandboxInitPayload {
  type: 'ride:init';
  bundle: string;
  module: string;
  capabilities: string[];
  themeSnapshot: RideThemeSnapshot;
  context: RideModuleContext;
  platform: PlatformName;
  locale: string;
  subPath: string;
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

export function requiredCapability(kind: string, payload: unknown): string | null {
  switch (kind) {
    case 'ext:http': {
      const target =
        typeof payload === 'object' && payload !== null && 'module' in payload
          ? String((payload as { module?: string }).module ?? 'self')
          : 'self';
      return `ext_http:${target}`;
    }
    case 'context:get':
      return 'agent.read';
    case 'ui:toast':
      return 'ui.toast';
    case 'ui:copyText':
      return 'ui.clipboard';
    case 'ui:openUrl':
      return 'ui.open_url';
    case 'ui:pickFiles':
      return 'ui.pick_files';
    case 'navigation:navigateApp':
    case 'navigation:goBack':
      return 'navigation';
    default:
      return `unknown:${kind}`;
  }
}

export function isCapabilityAllowed(
  declared: ReadonlySet<string>,
  kind: string,
  payload: unknown,
): boolean {
  if (declared.has('*')) return true;
  const req = requiredCapability(kind, payload);
  if (!req) return true;
  if (declared.has(req)) return true;
  if (kind === 'ext:http') {
    if (declared.has('ext_http:*') || declared.has('ext_http:self')) return true;
    const mod =
      typeof payload === 'object' && payload !== null && 'module' in payload
        ? String((payload as { module?: string }).module ?? '')
        : '';
    if (mod && (declared.has(`ext.http:${mod}`) || declared.has(`ext_http:${mod}`))) {
      return true;
    }
  }
  return false;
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
  context: RideModuleContext;
  platform: PlatformName;
  locale: string;
  subPath?: string;
  onRequest: (req: SandboxRpcRequest) => Promise<unknown>;
}): {
  pushTheme: (snapshot: RideThemeSnapshot) => void;
  pushContext: (context: RideModuleContext) => void;
  dispose: () => void;
} {
  const channel = new MessageChannel();
  const allowed = new Set(opts.capabilities);

  channel.port1.onmessage = async (event: MessageEvent<SandboxRpcRequest>) => {
    const req = event.data;
    if (!req || typeof req.id !== 'number') return;
    if (!isCapabilityAllowed(allowed, req.kind, req.payload)) {
      const missing = requiredCapability(req.kind, req.payload) ?? req.kind;
      channel.port1.postMessage({
        id: req.id,
        ok: false,
        error: `capability denied (${missing}) for module ${opts.module}`,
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
    context: opts.context,
    platform: opts.platform,
    locale: opts.locale,
    subPath: opts.subPath ?? '/',
  };

  opts.iframe.contentWindow?.postMessage(initPayload, '*', [channel.port2]);

  return {
    pushTheme(snapshot) {
      channel.port1.postMessage({ type: 'ride:theme', snapshot });
    },
    pushContext(context) {
      channel.port1.postMessage({ type: 'ride:context', context });
    },
    dispose() {
      channel.port1.close();
    },
  };
}

export function applyThemeTokenSnapshot(snapshot: RideThemeSnapshot, root?: HTMLElement): void {
  const target = root ?? (typeof document !== 'undefined' ? document.documentElement : null);
  if (!target) return;
  target.setAttribute('data-theme', snapshot.mode);
  target.classList.toggle('dark', snapshot.mode === 'dark');
  for (const [name, value] of Object.entries(snapshot.tokens)) {
    target.style.setProperty(name, value);
  }
}

/**
 * Sandbox-side L2 client SDK initialized from the one-time `ride:init` MessageChannel port.
 */
export function createSandboxClientSdk(): Promise<RideModuleSdk> {
  return new Promise((resolve) => {
    const onInit = (event: MessageEvent<SandboxInitPayload>) => {
      const data = event.data;
      if (!data || data.type !== 'ride:init' || !event.ports || event.ports.length === 0) {
        return;
      }
      window.removeEventListener('message', onInit);
      const port = event.ports[0];
      let nextId = 1;
      let currentTheme = data.themeSnapshot;
      let currentContext = data.context;
      let subPath = data.subPath || '/';
      const pending = new Map<
        number,
        { resolve: (v: unknown) => void; reject: (err: Error) => void }
      >();
      const themeListeners = new Set<(snap: RideThemeSnapshot) => void>();
      const contextListeners = new Set<(ctx: RideModuleContext) => void>();

      applyThemeTokenSnapshot(currentTheme);

      port.onmessage = (msg: MessageEvent) => {
        const payload = msg.data as
          | SandboxRpcResponse
          | { type: 'ride:theme'; snapshot: RideThemeSnapshot }
          | { type: 'ride:context'; context: RideModuleContext }
          | undefined;
        if (!payload) return;
        if ('id' in payload && typeof payload.id === 'number') {
          const entry = pending.get(payload.id);
          if (!entry) return;
          pending.delete(payload.id);
          if (payload.ok) {
            entry.resolve(payload.result);
          } else {
            entry.reject(new Error(payload.error ?? 'sandbox rpc failed'));
          }
          return;
        }
        if ('type' in payload && payload.type === 'ride:theme') {
          currentTheme = payload.snapshot;
          applyThemeTokenSnapshot(currentTheme);
          for (const cb of themeListeners) cb(currentTheme);
        } else if ('type' in payload && payload.type === 'ride:context') {
          currentContext = payload.context;
          for (const cb of contextListeners) cb(currentContext);
        }
      };

      const call = <T>(kind: string, payload?: unknown): Promise<T> =>
        new Promise((res, rej) => {
          const id = nextId++;
          pending.set(id, {
            resolve: (v) => res(v as T),
            reject: rej,
          });
          port.postMessage({ id, kind, payload } satisfies SandboxRpcRequest);
        });

      const sdk: RideModuleSdk = {
        ext: {
          http: (opts) => call('ext:http', opts),
        },
        context: {
          get: () => call<RideModuleContext>('context:get'),
          subscribe: (cb) => {
            contextListeners.add(cb);
            cb(currentContext);
            return () => contextListeners.delete(cb);
          },
        },
        theme: {
          getSnapshot: () => currentTheme,
          onChange: (cb) => {
            themeListeners.add(cb);
            return () => themeListeners.delete(cb);
          },
        },
        navigation: {
          getSubPath: () => subPath,
          pushSubPath: (next) => {
            subPath = next;
          },
          navigateApp: (targetRoute) => call('navigation:navigateApp', { targetRoute }),
          goBack: () => call('navigation:goBack'),
        },
        ui: {
          toast: (message, severity) => {
            void call('ui:toast', { message, severity });
          },
          copyText: (text) => call('ui:copyText', { text }),
          openUrl: (url) => call('ui:openUrl', { url }),
          pickFiles: (opts) => call<PickedFileMeta[]>('ui:pickFiles', opts),
        },
        layout: {
          getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
          getPlatform: () => data.platform,
          getLocale: () => data.locale,
        },
      };
      resolve(sdk);
    };

    window.addEventListener('message', onInit);
  });
}

export interface LruSandboxEntry<T = unknown> {
  key: string;
  subPath: string;
  value: T;
}

/**
 * Bounded LRU pool for L2 sandbox instances (1-2 on mobile/compact, 4-6 on desktop).
 * Preserves per-module subPath while evicting the least-recently-used hidden instances.
 */
export class SandboxLruPool<T = unknown> {
  private entries: Array<LruSandboxEntry<T>> = [];
  private maxSize: number;
  private onEvict?: (entry: LruSandboxEntry<T>) => void;

  constructor(maxSize: number, onEvict?: (entry: LruSandboxEntry<T>) => void) {
    this.maxSize = Math.max(1, maxSize);
    this.onEvict = onEvict;
  }

  setMaxSize(next: number): LruSandboxEntry<T>[] {
    this.maxSize = Math.max(1, next);
    return this.trim();
  }

  get(key: string): LruSandboxEntry<T> | undefined {
    const idx = this.entries.findIndex((e) => e.key === key);
    if (idx === -1) return undefined;
    const [item] = this.entries.splice(idx, 1);
    this.entries.push(item);
    return item;
  }

  put(key: string, value: T, subPath = '/'): LruSandboxEntry<T>[] {
    const idx = this.entries.findIndex((e) => e.key === key);
    if (idx !== -1) {
      const [existing] = this.entries.splice(idx, 1);
      if (existing.value !== value) {
        this.onEvict?.(existing);
      }
      this.entries.push({ key, value, subPath });
      return [];
    }
    this.entries.push({ key, value, subPath });
    return this.trim();
  }

  updateSubPath(key: string, subPath: string): void {
    const found = this.entries.find((e) => e.key === key);
    if (found) found.subPath = subPath;
  }

  keys(): string[] {
    return this.entries.map((e) => e.key);
  }

  size(): number {
    return this.entries.length;
  }

  clear(): void {
    const evicted = this.entries.splice(0, this.entries.length);
    for (const item of evicted) this.onEvict?.(item);
  }

  private trim(): LruSandboxEntry<T>[] {
    const evicted: LruSandboxEntry<T>[] = [];
    while (this.entries.length > this.maxSize) {
      const oldest = this.entries.shift();
      if (oldest) {
        evicted.push(oldest);
        this.onEvict?.(oldest);
      }
    }
    return evicted;
  }
}
