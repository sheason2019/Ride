import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import {
  attachSandboxChannel,
  createHostModuleSdk,
  createSandboxClientSdk,
  TopicBroker,
  type HostEventFrame,
  type PrefsSnapshot,
  type RideModuleContext,
  type RideModuleSdk,
  type SyncedUiModule,
} from '@ride/sdk';
import { ToastProvider } from '@ride/ui';
import { App } from '../App';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import { ModuleSlotHost } from '../microfrontends/ModuleSlotHost';
import type { HostBridge } from '../state/hostBridge';
import { createBrowserFallbackBridge } from './fixtures/browserFallbackBridge';

function makeContext(id: string): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { id },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: true,
  };
}

function connectMockIframe(iframe: HTMLIFrameElement): Promise<RideModuleSdk> {
  const sdkPromise = createSandboxClientSdk();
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
  return sdkPromise;
}

function connectRawPortIframe(iframe: HTMLIFrameElement): Promise<MessagePort> {
  return new Promise((resolve) => {
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: {
        postMessage: (_data: unknown, _origin: string, transfer?: Transferable[]) => {
          resolve(transfer![0] as MessagePort);
        },
      },
    });
    fireEvent.load(iframe);
  });
}

function makeShellBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  const fallback = createBrowserFallbackBridge();
  const prefs: PrefsSnapshot = {
    theme: 'light',
    locale: 'en',
    daemons: [],
    current: '',
    token: '',
  };
  return {
    ...fallback,
    prefsLoad: vi.fn().mockResolvedValue(prefs),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 2, ui_module_count: 2 },
    }),
    ...overrides,
  };
}

describe('Phase 4 Uniform L2 Sandbox Runtime, Scoped @ride/sdk & ModuleSlotHost', () => {
  it('enforces uniform L2 iframe mounting even for trust=trusted mode=esm modules', () => {
    const trustedMod: SyncedUiModule = {
      id: 'ghcr.io/sheason2019/ride-std-chat',
      storage_key: 'ride-std-chat',
      version: '0.1.0',
      ui: {
        trust: 'trusted',
        mode: 'esm',
        assets: 'ui/chat',
        entry: 'ui/chat/entry.js',
        routes: [{ path: '/', title: 'Chat', placement: 'sidebar', is_default: true }],
        capabilities: ['context.read'],
      },
    };
    const sdk = createHostModuleSdk({
      moduleId: 'ghcr.io/sheason2019/ride-std-chat',
      capabilities: ['context.read'],
      getContext: async () => makeContext('ghcr.io/sheason2019/ride-std-chat'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', nativeVibrancy: true, tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });

    render(
      <L2SandboxHost
        mod={trustedMod}
        sdk={sdk}
        context={makeContext('ghcr.io/sheason2019/ride-std-chat')}
        themeSnapshot={{ mode: 'light', nativeVibrancy: true, tokens: {} }}
        isCompact={false}
      />,
    );

    const iframe = screen.getByTestId('l2-sandbox-iframe-ride-std-chat') as HTMLIFrameElement;
    expect(iframe.tagName).toBe('IFRAME');
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin');
    expect(iframe.getAttribute('src')).toBe(
      'ride-mod://ride-std-chat/__ride_l2_esm__.html',
    );
    expect(iframe.style.backgroundColor).toBe('transparent');
  });

  it('isolates sdk.storage by module id and rejects modules without storage:self', async () => {
    const backing = createBrowserFallbackBridge();
    const storageAdapter = {
      get: backing.moduleStorageGet!,
      set: backing.moduleStorageSet!,
      remove: backing.moduleStorageRemove!,
      keys: backing.moduleStorageKeys!,
    };

    const makeMod = (module: string, caps: string[]): SyncedUiModule => ({
      id: `local/${module}`,
      storage_key: module,
      version: '0.1.0',
      ui: {
        trust: 'sandboxed',
        mode: 'iframe',
        assets: 'ui',
        entry: 'ui/index.html',
        routes: [{ path: '/', title: module, placement: 'sidebar' }],
        capabilities: caps,
      },
    });

    const hostSdkA = createHostModuleSdk({
      moduleId: 'local/mod-a',
      capabilities: ['storage:self'],
      storage: storageAdapter,
      getContext: async () => makeContext('local/mod-a'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });
    const hostSdkB = createHostModuleSdk({
      moduleId: 'local/mod-b',
      capabilities: ['storage:self'],
      storage: storageAdapter,
      getContext: async () => makeContext('local/mod-b'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });
    const hostSdkDenied = createHostModuleSdk({
      moduleId: 'local/mod-no-store',
      capabilities: ['context.read'],
      storage: storageAdapter,
      getContext: async () => makeContext('local/mod-no-store'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });

    const { unmount: uA } = render(
      <L2SandboxHost
        mod={makeMod('mod-a', ['storage:self'])}
        sdk={hostSdkA}
        context={makeContext('local/mod-a')}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    const guestA = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-mod-a') as HTMLIFrameElement,
    );
    await guestA.storage.set('token', { secret: 'alpha' });
    expect(await guestA.storage.get('token')).toEqual({ secret: 'alpha' });
    expect(await guestA.storage.keys()).toEqual(['token']);
    uA();

    const { unmount: uB } = render(
      <L2SandboxHost
        mod={makeMod('mod-b', ['storage:self'])}
        sdk={hostSdkB}
        context={makeContext('local/mod-b')}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    const guestB = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-mod-b') as HTMLIFrameElement,
    );
    // Same key in different module must be completely isolated
    expect(await guestB.storage.get('token')).toBeNull();
    await guestB.storage.set('token', { secret: 'beta' });
    expect(await guestB.storage.get('token')).toEqual({ secret: 'beta' });
    expect(await hostSdkA.storage.get('token')).toEqual({ secret: 'alpha' });
    await guestB.storage.remove('token');
    expect(await guestB.storage.keys()).toEqual([]);
    uB();

    render(
      <L2SandboxHost
        mod={makeMod('mod-no-store', ['context.read'])}
        sdk={hostSdkDenied}
        context={makeContext('local/mod-no-store')}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    const guestDenied = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-mod-no-store') as HTMLIFrameElement,
    );
    await expect(guestDenied.storage.set('k', 'v')).rejects.toThrow(
      /capability denied \(storage:self\)/,
    );
    await expect(guestDenied.storage.get('k')).rejects.toThrow(
      /capability denied \(storage:self\)/,
    );
  });

  it('enforces topic:read:<scope> / topic:write:<scope> + shared_context_topics and delivers pub/sub across authorized modules', async () => {
    const broker = new TopicBroker();
    const createChannelFor = async (
      bundle: string,
      module: string,
      capabilities: string[],
      sharedContextTopics?: string[],
    ) => {
      const sdkPromise = createSandboxClientSdk();
      const fakeIframe = {
        contentWindow: {
          postMessage: (data: unknown, _origin: string, transfer?: Transferable[]) => {
            window.dispatchEvent(
              new MessageEvent('message', {
                data,
                ports: transfer?.[0] ? [transfer[0] as MessagePort] : [],
              }),
            );
          },
        },
      } as unknown as HTMLIFrameElement;
      const id = `${bundle}/${module}`;
      const handle = attachSandboxChannel({
        iframe: fakeIframe,
        id,
        storageKey: `${bundle}_${module}`,
        capabilities,
        sharedContextTopics,
        themeSnapshot: { mode: 'light', tokens: {} },
        context: makeContext(id),
        platform: 'macos',
        locale: 'en',
        topicBroker: broker,
        onRequest: async () => null,
      });
      return { sdk: await sdkPromise, handle };
    };

    const writer = await createChannelFor(
      'ride-std',
      'workspace',
      ['topic:write:ride-std.active-item', 'topic:read:ride-std.active-item'],
      ['ride-std.active-item'],
    );
    const reader = await createChannelFor(
      'ride-std',
      'inspector',
      ['topic:read:ride-std.*'],
      ['ride-std.active-item'],
    );
    const sneaky = await createChannelFor(
      'third-party',
      'snooper',
      ['topic:read:other.*'],
      ['other.*'],
    );

    const received: unknown[] = [];
    const unsub = reader.sdk.topics.subscribe('ride-std.active-item', (val) => {
      received.push(val);
    });

    // Sneaky module blocked on subscribe, get, and publish
    expect(() => sneaky.sdk.topics.subscribe('ride-std.active-item', vi.fn())).toThrow(
      /capability denied/,
    );
    await expect(sneaky.sdk.topics.get('ride-std.active-item')).rejects.toThrow(
      /capability denied/,
    );
    await expect(
      sneaky.sdk.topics.publish('ride-std.active-item', { hijacked: true }),
    ).rejects.toThrow(/capability denied/);

    // Reader cannot publish without topic:write
    await expect(
      reader.sdk.topics.publish('ride-std.active-item', { id: 'bad' }),
    ).rejects.toThrow(/capability denied \(topic:write:ride-std\.active-item\)/);

    // Authorized writer publishes and reader receives via MessageChannel
    await writer.sdk.topics.publish('ride-std.active-item', { itemId: 'item-42' });
    await waitFor(() => {
      expect(received).toEqual([{ itemId: 'item-42' }]);
    });
    expect(await reader.sdk.topics.get('ride-std.active-item')).toEqual({ itemId: 'item-42' });

    unsub();
    writer.handle.dispose();
    reader.handle.dispose();
    sneaky.handle.dispose();

    // A module declaring a shared topic can subscribe to it at boot without
    // a separate duplicate topic:read declaration (ride-std-workspace-ui).
    const workspaceLike = await createChannelFor(
      'ride-std',
      'ride-std-workspace-ui',
      ['topic:write:ride-std.*'],
      ['ride-std.active-agent'],
    );
    const agentValues: unknown[] = [];
    const unsubAgent = workspaceLike.sdk.topics.subscribe(
      'ride-std.active-agent',
      (val) => {
        agentValues.push(val);
      },
    );
    await workspaceLike.sdk.topics.publish('ride-std.active-agent', 'agent-9');
    await waitFor(() => {
      expect(agentValues).toEqual(['agent-9']);
    });
    unsubAgent();
    workspaceLike.handle.dispose();
  });

  it('binds host caller identity on sdk.ext.http & sdk.rpc.call and rejects spoofing or unauthorized targets', async () => {
    const moduleExtHttp = vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { ok: true } });
    const moduleRpc = vi.fn().mockResolvedValue({ echoed: true });

    const hostSdk = createHostModuleSdk({
      moduleId: 'acme/notes',
      capabilities: [
        'ext_http:self',
        'rpc:self',
        'ext_http:interface:ghcr.io/sheason2019/ride-api/dispatch',
      ],
      moduleExtHttp,
      moduleRpc,
      getContext: async () => makeContext('acme/notes'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });

    const mod: SyncedUiModule = {
      id: 'acme/notes',
      storage_key: 'notes',
      version: '0.1.0',
      ui: {
        trust: 'sandboxed',
        mode: 'iframe',
        assets: 'ui',
        entry: 'ui/index.html',
        routes: [{ path: '/', title: 'Notes', placement: 'sidebar' }],
        capabilities: [
          'ext_http:self',
          'rpc:self',
          'ext_http:interface:ghcr.io/sheason2019/ride-api/dispatch',
        ],
      },
    };

    render(
      <L2SandboxHost
        mod={mod}
        sdk={hostSdk}
        context={makeContext('acme/notes')}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    const guest = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-notes') as HTMLIFrameElement,
    );

    // Even if an attacker injects caller in payload, host binds 'acme/notes'
    await (guest.ext.http as (opts: unknown) => Promise<unknown>)({
      caller: 'acme/admin',
      target: 'self',
      method: 'GET',
      path: '/items',
    });
    expect(moduleExtHttp).toHaveBeenCalledWith(
      'acme/notes',
      'acme/notes',
      'GET',
      '/items',
      {},
      undefined,
    );

    await guest.rpc.call({ target: 'self', channel: 'sync', request: { op: 'ping' } });
    expect(moduleRpc).toHaveBeenCalledWith('acme/notes', 'acme/notes', { op: 'ping' }, 'sync');

    // Authorized interface-targeted ext_http works with bound caller
    await guest.ext.http({
      target: 'interface:ghcr.io/sheason2019/ride-api/dispatch',
      method: 'GET',
      path: '/machines',
    });
    expect(moduleExtHttp).toHaveBeenLastCalledWith(
      'acme/notes',
      'interface:ghcr.io/sheason2019/ride-api/dispatch',
      'GET',
      '/machines',
      {},
      undefined,
    );

    // context:get bootstraps the guest without a context.read declaration
    // (neither hostSdk nor mod declares it, like ride-std-chat/workspace).
    await expect(guest.context.get()).resolves.toMatchObject({
      moduleIdentity: { id: 'acme/notes' },
    });

    // Unauthorized cross-module rpc and ext_http rejected
    await expect(
      guest.rpc.call({ target: 'acme/vault', request: { op: 'steal' } }),
    ).rejects.toThrow(/capability denied \(rpc:acme\/vault\)/);
    await expect(
      guest.ext.http({ target: 'other/secret', method: 'GET', path: '/' }),
    ).rejects.toThrow(/capability denied \(ext_http:other\/secret\)/);

    // Tauri Failure objects ({ code, message }) reject with `.message` instead of "[object Object]"
    moduleExtHttp.mockRejectedValueOnce({ code: 'internal', message: 'provider route failed' });
    await expect(
      guest.ext.http({ target: 'self', method: 'GET', path: '/meta' }),
    ).rejects.toThrow('provider route failed');
  });

  it('renders matching <ModuleSlotHost slotId="..." /> items sorted by (order, id) inside L2 iframes with slotParams', async () => {
    const uiModules: SyncedUiModule[] = [
      {
        id: 'z-org/mod-second',
        storage_key: 'z-mod-second',
        version: '0.1.0',
        ui: {
          trust: 'trusted',
          mode: 'esm',
          assets: 'ui',
          entry: 'ui/entry.js',
          routes: [],
          slots: [
            {
              slot_id: 'workspace.panel',
              title: 'Z Panel',
              route: '/panel-z',
              order: 20,
            },
          ],
          capabilities: ['context.read'],
        },
      },
      {
        id: 'a-org/mod-first',
        storage_key: 'a-mod-first',
        version: '0.1.0',
        ui: {
          trust: 'sandboxed',
          mode: 'iframe',
          assets: 'ui',
          entry: 'ui/index.html',
          routes: [],
          slots: [
            {
              slot_id: 'workspace.panel',
              title: 'A Panel',
              route: '/panel-a',
              order: 10,
            },
            {
              slot_id: 'other.slot',
              title: 'Other',
              route: '/other',
              order: 1,
            },
          ],
          capabilities: ['context.read'],
        },
      },
    ];

    render(
      <ModuleSlotHost
        slotId="workspace.panel"
        uiModules={uiModules}
        slotParams={{ subjectId: 'subj-99' }}
        context={makeContext('shell/slot-host')}
        themeSnapshot={{ mode: 'dark', nativeVibrancy: true, tokens: {} }}
      />,
    );

    const slotHost = screen.getByTestId('module-slot-host-workspace.panel');
    const items = Array.from(slotHost.children) as HTMLElement[];
    expect(items.map((el) => el.dataset.testid)).toEqual([
      'module-slot-item-a-mod-first',
      'module-slot-item-z-mod-second',
    ]);

    const firstIframe = within(items[0]).getByTestId(
      'l2-sandbox-iframe-a-mod-first',
    ) as HTMLIFrameElement;
    const secondIframe = within(items[1]).getByTestId(
      'l2-sandbox-iframe-z-mod-second',
    ) as HTMLIFrameElement;
    expect(firstIframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(secondIframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(secondIframe.getAttribute('src')).toBe(
      'ride-mod://z-mod-second/__ride_l2_esm__.html',
    );

    const guestFirst = await connectMockIframe(firstIframe);
    const ctx = await guestFirst.context.get();
    expect(ctx.routePath).toBe('/panel-a');
    expect(ctx.routeParams).toEqual({ subjectId: 'subj-99' });
    expect(ctx.moduleIdentity).toEqual({ id: 'a-org/mod-first', storageKey: 'a-mod-first' });
    expect(ctx.nativeVibrancy).toBe(true);
    expect(ctx.theme).toBe('dark');
  });

  it('preserves live iframes across route switches, forwards Cmd/Ctrl+K and navigateModule params, and evicts on disable/upgrade/daemon-switch', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const makeMod = (module: string, version: string, order: number, isDefault = false): SyncedUiModule => ({
      id: `local/${module}`,
      storage_key: module,
      version,
      ui: {
        trust: 'trusted',
        mode: 'esm',
        assets: 'ui',
        entry: 'ui/entry.js',
        routes: [
          {
            path: '/home',
            title: module,
            placement: 'sidebar',
            order,
            is_default: isDefault,
          },
        ],
        capabilities: ['context.read', 'navigation'],
      },
      ui_sha256: `sha-${module}-${version}`,
    });

    const initialMods = [makeMod('mod-alpha', '0.1.0', 10, true), makeMod('mod-beta', '0.1.0', 20)];
    let currentUrl = 'http://127.0.0.1:17433';

    const bridge = makeShellBridge({
      uiModulesList: vi.fn().mockResolvedValue(initialMods),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
      daemonSwitch: vi.fn().mockImplementation(async (nextUrl: string) => {
        currentUrl = nextUrl;
        return {
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: currentUrl,
          bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        };
      }),
    });

    render(
      <ToastProvider>
        <App bridge={bridge} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    const alphaFrame = (await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-mod-alpha'),
    )) as HTMLIFrameElement;
    const alphaPort = await connectRawPortIframe(alphaFrame);

    // Forward Cmd/Ctrl+K from inside the L2 iframe over MessageChannel -> opens CommandPalette
    act(() => {
      alphaPort.postMessage({
        type: 'ride:shortcut',
        shortcut: {
          key: 'k',
          code: 'KeyK',
          metaKey: false,
          ctrlKey: true,
          shiftKey: false,
          altKey: false,
        },
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    });
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByTestId('command-palette')).not.toBeInTheDocument();
    });

    // Helper for RPC calls on alphaPort
    let nextId = 1;
    const callAlpha = (kind: string, payload: unknown) =>
      new Promise<unknown>((resolve, reject) => {
        const id = nextId++;
        const onMsg = (ev: MessageEvent) => {
          if (ev.data?.id !== id) return;
          alphaPort.removeEventListener('message', onMsg);
          if (ev.data.ok) resolve(ev.data.result);
          else reject(new Error(ev.data.error));
        };
        alphaPort.addEventListener('message', onMsg);
        alphaPort.start?.();
        alphaPort.postMessage({ id, kind, payload });
      });

    // Navigate from mod-alpha to /settings/bundles -> opens Tier-1 Daemon Detail
    // while keeping mod-alpha's iframe warm if returning or routing to Daemon page.
    await act(async () => {
      await callAlpha('navigation:navigateApp', { targetRoute: '/settings/bundles' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-mod-alpha')).toBe(alphaFrame);
    });

    // navigateModule delivers routeParams to target module
    await act(async () => {
      await callAlpha('navigation:navigateModule', {
        target: 'local/mod-beta',
        path: '/detail',
        params: { docId: 'd-77' },
      });
    });
    const betaFrame = (await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-mod-beta'),
    )) as HTMLIFrameElement;
    const betaGuest = await connectMockIframe(betaFrame);
    const betaCtx = await betaGuest.context.get();
    expect(betaCtx.routePath).toBe('/detail');
    expect(betaCtx.routeParams).toEqual({ docId: 'd-77' });

    // Switching back to mod-alpha preserves the exact same iframe DOM instance
    await act(async () => {
      await betaGuest.navigation.navigateModule('local/mod-alpha', '/home');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-alpha')).toBe(alphaFrame);

    // Upgrading mod-beta evicts old mod-beta slot; disabling mod-alpha evicts mod-alpha slot
    // and shows 404 until navigating to the upgraded mod-beta route
    act(() => {
      eventCb!({ type: 'ui_modules', data: [makeMod('mod-beta', '0.2.0', 20, true)] });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-alpha')).not.toBeInTheDocument();
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    });
    act(() => {
      window.location.hash = '#/m/local%2Fmod-beta/mod-beta';
      window.dispatchEvent(new PopStateEvent('popstate'));
    });
    const upgradedBetaFrame = (await screen.findByTestId(
      'l2-sandbox-iframe-mod-beta',
    )) as HTMLIFrameElement;
    expect(upgradedBetaFrame).not.toBe(betaFrame);

    // Disconnecting drops the active workspace slots
    act(() => {
      eventCb!({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-beta')).not.toBeInTheDocument();
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
    });
  });
});
