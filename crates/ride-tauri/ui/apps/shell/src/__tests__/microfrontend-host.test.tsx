import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import {
  attachSandboxChannel,
  createHostModuleSdk,
  createSandboxClientSdk,
  isCapabilityAllowed,
  SandboxLruPool,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
  type SyncedUiModule,
} from '@ride/sdk';
import { ToastProvider } from '@ride/ui';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
// eslint-disable-next-line @typescript-eslint/ban-ts-comment
// @ts-ignore JS microfrontend entry verified directly in Vitest
import * as personaEntry from '../../../../../../ride-std-ext/ride-std-ext-persona/ui/entry.js';

function makeTheme(mode: 'light' | 'dark' = 'light', nativeVibrancy = false): RideThemeSnapshot {
  return {
    mode,
    nativeVibrancy,
    tokens: {
      '--md-sys-color-primary': mode === 'dark' ? '#d0bcff' : '#6750a4',
      '--md-sys-color-surface': mode === 'dark' ? '#141218' : '#fef7ff',
    },
  };
}

function makeContext(overrides: Partial<RideModuleContext> = {}): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { id: 'local/notes', storageKey: 'local_notes' },
    routePath: '/',
    routeParams: { agentId: 'agent-1' },
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
    ...overrides,
  };
}

function makeMockSdk(overrides: Partial<RideModuleSdk> = {}): RideModuleSdk {
  const ctx = makeContext();
  return {
    ext: {
      http: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: {} }),
    },
    rpc: {
      call: vi.fn().mockResolvedValue({}),
    },
    storage: {
      get: vi.fn().mockResolvedValue(null),
      set: vi.fn().mockResolvedValue(undefined),
      remove: vi.fn().mockResolvedValue(undefined),
      keys: vi.fn().mockResolvedValue([]),
    },
    topics: {
      get: vi.fn().mockResolvedValue(undefined),
      publish: vi.fn().mockResolvedValue(undefined),
      subscribe: () => () => {},
    },
    context: {
      get: vi.fn().mockResolvedValue(ctx),
      subscribe: vi.fn().mockImplementation((cb) => {
        cb(ctx);
        return () => {};
      }),
    },
    theme: {
      getSnapshot: () => makeTheme('light'),
      onChange: () => () => {},
    },
    navigation: {
      getSubPath: () => '/',
      pushSubPath: vi.fn(),
      navigateApp: vi.fn().mockResolvedValue(undefined),
      navigateModule: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
    },
    ui: {
      toast: vi.fn(),
      copyText: vi.fn().mockResolvedValue(undefined),
      openUrl: vi.fn().mockResolvedValue(undefined),
      pickFiles: vi.fn().mockResolvedValue([]),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      subscribeInsets: (cb: (i: { top: number; right: number; bottom: number; left: number; ime: number }) => void) => { cb({ top: 0, right: 0, bottom: 0, left: 0, ime: 0 }); return () => {}; },
      getPlatform: () => 'macos',
      getLocale: () => 'en',
    },
    ...overrides,
  };
}

function makeSandboxMod(module: string, capabilities: string[]): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: module,
    version: '0.1.0',
    ui: {
      trust: 'sandboxed',
      mode: 'iframe',
      assets: 'ui',
      entry: 'ui/index.html',
      capabilities,
      routes: [{ path: `/${module}`, title: module, placement: 'sidebar', icon: null }],
    },
    ui_sha256: `sha-${module}`,
    cache_dir: null,
  };
}

describe('Microfrontend Uniform L2 Loader & @ride/sdk Sandbox Gateway', () => {
  it('enforces capability allowlist over MessageChannel and rejects unauthorized RPCs', async () => {
    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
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

    const onRequest = vi.fn().mockResolvedValue({ status: 200, body: { ok: true } });
    const sdkPromise = createSandboxClientSdk();

    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes',
      capabilities: ['context.read', 'ext_http:local/notes'],
      themeSnapshot: makeTheme('light', true),
      context: makeContext({ nativeVibrancy: true }),
      platform: 'macos',
      locale: 'en',
      onRequest,
    });

    const clientSdk = await sdkPromise;
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
    expect(document.documentElement.dataset.nativeVibrancy).toBe('true');
    expect(document.documentElement.style.backgroundColor).toBe('transparent');
    expect(document.documentElement.style.getPropertyValue('--md-sys-color-primary')).toBe('#6750a4');

    const allowedReply = await clientSdk.ext.http({
      target: 'local/notes',
      method: 'GET',
      path: '/list',
    });
    expect(allowedReply).toEqual({ status: 200, body: { ok: true } });
    expect(onRequest).toHaveBeenCalledTimes(1);

    await expect(
      clientSdk.ext.http({ target: 'local/machines', method: 'GET', path: '/machines' }),
    ).rejects.toThrow(/capability denied \(ext_http:local\/machines\)/);

    await expect(clientSdk.ui.copyText('secret')).rejects.toThrow(
      /capability denied \(ui\.clipboard\)/,
    );
    expect(onRequest).toHaveBeenCalledTimes(1);

    const themeSpy = vi.fn();
    clientSdk.theme.onChange(themeSpy);
    channel.pushTheme(makeTheme('dark', false));
    await waitFor(() => {
      expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
      expect(document.documentElement.dataset.nativeVibrancy).toBeUndefined();
      expect(document.documentElement.style.getPropertyValue('--md-sys-color-primary')).toBe('#d0bcff');
    });
    expect(themeSpy).toHaveBeenCalledWith(makeTheme('dark', false));

    channel.dispose();
  });

  it('evicts least-recently-used entries in SandboxLruPool and preserves subPath', () => {
    const evictedKeys: string[] = [];
    const pool = new SandboxLruPool<string>(2, (entry) => evictedKeys.push(entry.key));

    pool.put('a/one', 'slot-1', '/tab-a');
    pool.put('b/two', 'slot-2', '/tab-b');
    expect(pool.get('a/one')?.subPath).toBe('/tab-a');

    pool.put('c/three', 'slot-3', '/tab-c');
    expect(evictedKeys).toEqual(['b/two']);
    expect(pool.keys()).toEqual(['a/one', 'c/three']);

    pool.setMaxSize(1);
    expect(evictedKeys).toEqual(['b/two', 'a/one']);
    expect(pool.keys()).toEqual(['c/three']);
  });

  it('mounts L2SandboxHost iframe with sandbox="allow-scripts" (never allow-same-origin) and enforces compact LRU=2', async () => {
    const sdk = makeMockSdk();
    const ctx = makeContext();
    const modA = makeSandboxMod('mod-a', ['context.read']);
    const modB = makeSandboxMod('mod-b', ['context.read']);
    const modC = makeSandboxMod('mod-c', ['context.read']);

    const { rerender } = render(
      <L2SandboxHost
        mod={modA}
        sdk={sdk}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );

    const frameA = screen.getByTestId('l2-sandbox-iframe-mod-a') as HTMLIFrameElement;
    expect(frameA.getAttribute('sandbox')).toBe('allow-scripts');
    expect(frameA.getAttribute('sandbox')).not.toContain('allow-same-origin');
    expect(frameA.style.backgroundColor).toBe('transparent');
    fireEvent.load(frameA);

    rerender(
      <L2SandboxHost
        mod={modB}
        sdk={sdk}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );
    expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBeInTheDocument();
    expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();

    rerender(
      <L2SandboxHost
        mod={modC}
        sdk={sdk}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-a')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();
    expect(screen.getByTestId('l2-sandbox-iframe-mod-c')).toBeInTheDocument();
  });

  it('uniformly mounts trust=trusted mode=esm modules (ride-std-persona) inside L2 sandboxed iframe and executes over MessageChannel', async () => {
    const user = userEvent.setup();
    let stored = {
      agent_id: 'agent-1',
      name: 'Iris',
      description: 'Systems Architect',
      avatar: 'asset:avatars/iris.png',
      persona: { text: 'Initial persona', updated_at: '2026-12-07T00:00:00Z' },
    };

    const toast = vi.fn();
    const http = vi.fn().mockImplementation(async (opts: { method: string; path: string; body?: Record<string, unknown> }) => {
      if (opts.method === 'GET' && opts.path === '/agents/agent-1/self') {
        return { status: 200, headers: {}, body: stored };
      }
      if (opts.method === 'PUT' && opts.path === '/agents/agent-1/self') {
        stored = {
          ...stored,
          name: String(opts.body?.name ?? stored.name),
          description: String(opts.body?.description ?? stored.description),
          persona: { text: String(opts.body?.text ?? ''), updated_at: '2026-12-07T01:00:00Z' },
        };
        return { status: 200, headers: {}, body: stored };
      }
      return { status: 404, headers: {}, body: { error: 'not found' } };
    });

    const hostSdk = makeMockSdk({
      ext: { http },
      ui: {
        toast,
        copyText: vi.fn(),
        openUrl: vi.fn(),
        pickFiles: vi.fn(),
      },
    });

    const personaMod: SyncedUiModule = {
      id: 'ghcr.io/sheason2019/ride-std-ext-persona',
      storage_key: 'ride-std-ext-persona',
      version: '0.1.0',
      provides: ['ghcr.io/sheason2019/ride-api/persona@0.1.0'],
      ui: {
        trust: 'trusted',
        mode: 'esm',
        assets: 'ui/persona',
        entry: 'ui/persona/entry.js',
        capabilities: ['context.read', 'ext_http:self', 'ui.toast'],
        routes: [{ path: '/persona', title: 'Persona', placement: 'agent_action', icon: 'user' }],
      },
      ui_sha256: 'abc',
      cache_dir: null,
    };

    render(
      <ToastProvider>
        <L2SandboxHost
          mod={personaMod}
          sdk={hostSdk}
          context={makeContext({
            moduleIdentity: {
              id: 'ghcr.io/sheason2019/ride-std-ext-persona',
              storageKey: 'ride-std-ext-persona',
            },
            routeParams: { agentId: 'agent-1' },
          })}
          themeSnapshot={makeTheme('light')}
          isCompact={false}
        />
      </ToastProvider>,
    );

    // Must mount inside L2 sandboxed iframe via __ride_l2_esm__.html (ZERO L1 DOM root)
    expect(screen.queryByTestId('l1-module-root-ride-std-persona')).not.toBeInTheDocument();
    const iframe = screen.getByTestId('l2-sandbox-iframe-ride-std-ext-persona') as HTMLIFrameElement;
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(iframe.getAttribute('src')).toBe(
      'ride-mod://ride-std-ext-persona/__ride_l2_esm__.html?v=abc',
    );

    const guestSdkPromise = createSandboxClientSdk();
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: {
        postMessage: (data: unknown, _origin: string, transfer?: Transferable[]) => {
          window.dispatchEvent(
            new MessageEvent('message', {
              data,
              ports: transfer?.[0] ? [transfer[0] as MessagePort] : [],
            }),
          );
        },
      },
    });
    fireEvent.load(iframe);
    const guestSdk = await guestSdkPromise;

    const guestRoot = document.createElement('div');
    document.body.appendChild(guestRoot);
    const cleanup = personaEntry.mount(guestRoot, guestSdk);

    await waitFor(() => {
      expect(screen.getByTestId('persona-name')).toHaveTextContent('Iris');
      expect(screen.getByTestId('persona-text')).toHaveTextContent('Initial persona');
    });

    const img = screen.getByAltText('Iris') as HTMLImageElement;
    expect(img.getAttribute('src')).toBe('ride-media://agent-1/avatars/iris.png');

    await user.click(screen.getByTestId('persona-edit-btn'));
    const textArea = screen.getByTestId('persona-edit-form').querySelector('textarea[name="text"]') as HTMLTextAreaElement;
    await user.clear(textArea);
    await user.type(textArea, 'Updated sharp persona');
    await user.click(screen.getByRole('button', { name: 'Save' }));

    await waitFor(() => {
      expect(screen.getByTestId('persona-text')).toHaveTextContent('Updated sharp persona');
    });
    expect(toast).toHaveBeenCalledWith('Persona updated', 'success');
    expect(http).toHaveBeenCalledWith(
      expect.objectContaining({
        target: 'ghcr.io/sheason2019/ride-std-ext-persona',
        method: 'PUT',
        path: '/agents/agent-1/self',
      }),
    );

    cleanup?.();
    guestRoot.remove();
  });

  it('prevents ext_http:self privilege escalation across modules in both sandbox and host SDKs', async () => {
    const selfOnly = new Set(['ext_http:self']);
    const caller = { id: 'local/notes' };

    expect(isCapabilityAllowed(selfOnly, 'ext:http', { target: 'self' }, caller)).toBe(true);
    expect(isCapabilityAllowed(selfOnly, 'ext:http', {}, caller)).toBe(true);
    expect(isCapabilityAllowed(selfOnly, 'ext:http', { target: 'local/notes' }, caller)).toBe(true);

    // context is already pushed to the guest in the init payload, so
    // context:get needs no context.read declaration.
    expect(isCapabilityAllowed(selfOnly, 'context:get', {}, caller)).toBe(true);
    expect(isCapabilityAllowed(new Set(), 'context:get', {}, caller)).toBe(true);

    expect(isCapabilityAllowed(selfOnly, 'ext:http', { target: 'local/machines' }, caller)).toBe(
      false,
    );
    expect(isCapabilityAllowed(selfOnly, 'ext:http', { target: 'other/notes' }, caller)).toBe(
      false,
    );

    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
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

    const onRequest = vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { ok: true } });
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes',
      capabilities: ['ext_http:self'],
      themeSnapshot: makeTheme('light'),
      context: makeContext(),
      platform: 'macos',
      locale: 'en',
      onRequest,
    });
    const clientSdk = await sdkPromise;

    await clientSdk.ext.http({ method: 'GET', path: '/items' });
    expect(onRequest).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'ext:http',
        payload: expect.objectContaining({ target: 'local/notes', path: '/items' }),
      }),
    );

    await expect(
      clientSdk.ext.http({ target: 'local/machines', method: 'GET', path: '/secret' }),
    ).rejects.toThrow(/capability denied \(ext_http:local\/machines\)/);
    expect(onRequest).toHaveBeenCalledTimes(1);
    channel.dispose();

    const moduleExtHttpSpy = vi
      .fn()
      .mockResolvedValue({ status: 200, headers: {}, body: { ok: true } });
    const hostSdk = createHostModuleSdk({
      moduleId: 'local/notes',
      capabilities: ['ext_http:self', 'context.read'],
      moduleExtHttp: moduleExtHttpSpy,
      getContext: async () => makeContext(),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => makeTheme('light'),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });

    await hostSdk.ext.http({ target: 'self', method: 'GET', path: '/mine' });
    expect(moduleExtHttpSpy).toHaveBeenCalledWith(
      'local/notes',
      'local/notes',
      'GET',
      '/mine',
      {},
      undefined,
    );

    await expect(
      hostSdk.ext.http({ target: 'local/machines', method: 'GET', path: '/other' }),
    ).rejects.toThrow(/capability denied \(ext_http:local\/machines\)/);
    await expect(hostSdk.ui.copyText('nope')).rejects.toThrow(
      /capability denied \(ui\.clipboard\)/,
    );
  });

  it('enforces navigation and preferences capabilities across sandbox scopes', async () => {
    const openCommandPalette = vi.fn();
    const setThemePreference = vi.fn().mockResolvedValue(undefined);
    for (const [caps, expectedDenied] of [
      [['navigation'], 'preferences'],
      [['preferences'], 'navigation'],
    ] as const) {
      const sdk = makeMockSdk();
      sdk.navigation.openCommandPalette = openCommandPalette;
      sdk.preferences = {
        get: async () => ({ theme: 'light', locale: 'en' }),
        setTheme: setThemePreference,
        setLocale: async () => {},
        subscribe: () => () => {},
      };
      const mod = makeSandboxMod('notes-cap', [...caps]);
      const { unmount } = render(
        <L2SandboxHost
          scope="main"
          mod={mod}
          sdk={sdk}
          context={makeContext({
            moduleIdentity: { id: 'local/notes-cap', storageKey: 'notes-cap' },
          })}
          themeSnapshot={makeTheme('light')}
          isCompact={false}
        />,
      );
      const iframe = screen.getByTestId('l2-sandbox-iframe-notes-cap') as HTMLIFrameElement;
      const guestPromise = createSandboxClientSdk();
      Object.defineProperty(iframe, 'contentWindow', {
        configurable: true,
        value: {
          postMessage: (data: unknown, _origin: string, transfer?: Transferable[]) => {
            window.dispatchEvent(
              new MessageEvent('message', {
                data,
                ports: transfer?.[0] ? [transfer[0] as MessagePort] : [],
              }),
            );
          },
        },
      });
      fireEvent.load(iframe);
      const guestSdk = await guestPromise;
      if (expectedDenied === 'preferences') {
        await guestSdk.navigation.openCommandPalette?.();
        await expect(guestSdk.preferences?.setTheme('dark')).rejects.toThrow(
          /capability denied \(preferences\)/,
        );
      } else {
        await guestSdk.preferences?.setTheme('dark');
        await expect(guestSdk.navigation.openCommandPalette?.()).rejects.toThrow(
          /capability denied \(navigation\)/,
        );
      }
      unmount();
    }
    expect(openCommandPalette).toHaveBeenCalledTimes(1);
    expect(setThemePreference).toHaveBeenCalledWith('dark');
  });
});
