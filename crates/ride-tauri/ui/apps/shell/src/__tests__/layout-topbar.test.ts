import { describe, expect, it, vi } from 'vitest';
import { waitFor } from '@testing-library/react';
import {
  attachSandboxChannel,
  createHostModuleSdk,
  createSandboxClientSdk,
  type RideModuleContext,
  type RideThemeSnapshot,
  type SandboxRpcRequest,
  type TopBarDeclaration,
} from '@ride/sdk';

function makeTheme(): RideThemeSnapshot {
  return { mode: 'light', nativeVibrancy: false, tokens: {} };
}

function makeContext(): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { id: 'local/notes' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
  };
}

const DECL: TopBarDeclaration = {
  title: 'Agent Alpha',
  titleActionId: 'chat:switch-agent',
  primaryAction: { id: 'chat:new', label: 'New chat', icon: 'plus' },
};

function makeHostSdk(capabilities: string[], sink = vi.fn(), register = vi.fn(), scope?: string) {
  return createHostModuleSdk({
    moduleId: 'local/notes',
    scope,
    capabilities,
    setTopBar: sink,
    registerTopActionHandler: register,
    getContext: async () => makeContext(),
    subscribeContext: () => () => {},
    getThemeSnapshot: makeTheme,
    onThemeChange: () => () => {},
    navigateApp: async () => {},
    toast: () => {},
    platform: 'android',
    locale: 'en',
  });
}

function makeFakeIframe() {
  let transferredPort: MessagePort | null = null;
  const iframe = {
    contentWindow: {
      postMessage: vi.fn((data: unknown, _targetOrigin: string, transfer?: Transferable[]) => {
        transferredPort = (transfer?.[0] as MessagePort) ?? null;
        window.dispatchEvent(
          new MessageEvent('message', {
            data,
            ports: transferredPort ? [transferredPort] : [],
          }),
        );
      }),
    },
  } as unknown as HTMLIFrameElement;
  return iframe;
}

describe('layout.topBar host SDK (direct modules)', () => {
  it('forwards declarations to the sink and registers action handlers when capability is declared', () => {
    const sink = vi.fn();
    const handlers = new Set<(actionId: string) => void>();
    const register = vi.fn((cb: (actionId: string) => void) => {
      handlers.add(cb);
      return () => {
        handlers.delete(cb);
      };
    });
    const sdk = makeHostSdk(['layout.topbar'], sink, register);

    sdk.layout.topBar?.setTopBar(DECL);
    expect(sink).toHaveBeenCalledWith(DECL);
    sdk.layout.topBar?.setTopBar(null);
    expect(sink).toHaveBeenLastCalledWith(null);

    const seen: string[] = [];
    const unsubscribe = sdk.layout.topBar?.onTopAction((id) => seen.push(id)) ?? (() => {});
    expect(register).toHaveBeenCalledTimes(1);
    handlers.forEach((cb) => cb('chat:new'));
    expect(seen).toEqual(['chat:new']);
    unsubscribe();
    expect(handlers.size).toBe(0);
  });

  it('drops declarations and action handlers from non-main scopes but accepts main', () => {
    for (const scope of ['settings', 'slot-drawer:chat-actions', 'slot:foo:demo/notes:/']) {
      const sink = vi.fn();
      const register = vi.fn(() => () => {});
      const sdk = makeHostSdk(['layout.topbar'], sink, register, scope);
      sdk.layout.topBar?.setTopBar(DECL);
      sdk.layout.topBar?.setTopBar(null);
      const unsubscribe = sdk.layout.topBar?.onTopAction(() => {}) ?? (() => {});
      unsubscribe();
      expect(sink).not.toHaveBeenCalled();
      expect(register).not.toHaveBeenCalled();
    }

    const mainSink = vi.fn();
    const mainSdk = makeHostSdk(['layout.topbar'], mainSink, vi.fn(() => () => {}), 'main');
    mainSdk.layout.topBar?.setTopBar(DECL);
    expect(mainSink).toHaveBeenCalledWith(DECL);
  });

  it('denies setTopBar/onTopAction without the layout.topbar capability', () => {
    const sdk = makeHostSdk([]);
    expect(() => sdk.layout.topBar?.setTopBar(DECL)).toThrow(
      'capability denied (layout.topbar) for module local/notes',
    );
    expect(() => sdk.layout.topBar?.onTopAction(() => {})).toThrow(
      'capability denied (layout.topbar) for module local/notes',
    );
  });
});

describe('layout.topBar sandbox channel (iframe guests)', () => {
  it('routes guest declarations to the host request handler and host clicks back to the guest', async () => {
    const requests: SandboxRpcRequest[] = [];
    const iframe = makeFakeIframe();
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: ['layout.topbar'],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      locale: 'en',
      onRequest: vi.fn(async (req: SandboxRpcRequest) => {
        requests.push(req);
        return null;
      }),
    });
    const clientSdk = await sdkPromise;

    clientSdk.layout.topBar?.setTopBar(DECL);
    await waitFor(() => {
      expect(requests).toHaveLength(1);
    });
    expect(requests[0].kind).toBe('layout:setTopBar');
    expect(requests[0].payload).toEqual({ decl: DECL });

    const seen: string[] = [];
    const unsubscribe = clientSdk.layout.topBar?.onTopAction((id) => seen.push(id)) ?? (() => {});
    channel.pushTopAction('chat:new');
    await waitFor(() => {
      expect(seen).toEqual(['chat:new']);
    });

    unsubscribe();
    channel.pushTopAction('chat:new');
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(seen).toEqual(['chat:new']);
    channel.dispose();
  });

  it('never reaches the host handler without the layout.topbar capability', async () => {
    const onRequest = vi.fn().mockResolvedValue(null);
    const iframe = makeFakeIframe();
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe,
      id: 'local/notes',
      storageKey: 'local_notes--000000000000',
      capabilities: [],
      themeSnapshot: makeTheme(),
      context: makeContext(),
      platform: 'android',
      locale: 'en',
      onRequest,
    });
    const clientSdk = await sdkPromise;

    clientSdk.layout.topBar?.setTopBar(DECL);
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(onRequest).not.toHaveBeenCalled();
    channel.dispose();
  });
});
