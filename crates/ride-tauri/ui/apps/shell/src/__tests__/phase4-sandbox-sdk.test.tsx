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

function makeContext(bundle: string, module: string): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { bundle, module },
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
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', has_engine: false, module_count: 2, ui_module_count: 2 },
    }),
    ...overrides,
  };
}

describe('Phase 4 Uniform L2 Sandbox Runtime, Scoped @ride/sdk & ModuleSlotHost', () => {
  it('enforces uniform L2 iframe mounting even for trust=trusted mode=esm modules', () => {
    const trustedMod: SyncedUiModule = {
      bundle: 'ride-std',
      version: '0.1.0',
      module: 'ride-std-chat',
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
      bundleId: 'ride-std',
      moduleId: 'ride-std-chat',
      capabilities: ['context.read'],
      getContext: async () => makeContext('ride-std', 'ride-std-chat'),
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
        context={makeContext('ride-std', 'ride-std-chat')}
        themeSnapshot={{ mode: 'light', nativeVibrancy: true, tokens: {} }}
        isCompact={false}
      />,
    );

    const iframe = screen.getByTestId('l2-sandbox-iframe-ride-std-chat') as HTMLIFrameElement;
    expect(iframe.tagName).toBe('IFRAME');
    expect(iframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(iframe.getAttribute('sandbox')).not.toContain('allow-same-origin');
    expect(iframe.getAttribute('src')).toBe(
      'ride-mod://ride-std/ride-std-chat/__ride_l2_esm__.html',
    );
    expect(iframe.style.backgroundColor).toBe('transparent');
  });

  it('isolates sdk.storage by (bundle, module) and rejects modules without storage:self', async () => {
    const backing = createBrowserFallbackBridge();
    const storageAdapter = {
      get: backing.moduleStorageGet!,
      set: backing.moduleStorageSet!,
      remove: backing.moduleStorageRemove!,
      keys: backing.moduleStorageKeys!,
    };

    const makeMod = (bundle: string, module: string, caps: string[]): SyncedUiModule => ({
      bundle,
      version: '0.1.0',
      module,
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
      bundleId: 'bundle-one',
      moduleId: 'mod-a',
      capabilities: ['storage:self'],
      storage: storageAdapter,
      getContext: async () => makeContext('bundle-one', 'mod-a'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });
    const hostSdkB = createHostModuleSdk({
      bundleId: 'bundle-one',
      moduleId: 'mod-b',
      capabilities: ['storage:self'],
      storage: storageAdapter,
      getContext: async () => makeContext('bundle-one', 'mod-b'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });
    const hostSdkDenied = createHostModuleSdk({
      bundleId: 'bundle-one',
      moduleId: 'mod-no-store',
      capabilities: ['context.read'],
      storage: storageAdapter,
      getContext: async () => makeContext('bundle-one', 'mod-no-store'),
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
        mod={makeMod('bundle-one', 'mod-a', ['storage:self'])}
        sdk={hostSdkA}
        context={makeContext('bundle-one', 'mod-a')}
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
        mod={makeMod('bundle-one', 'mod-b', ['storage:self'])}
        sdk={hostSdkB}
        context={makeContext('bundle-one', 'mod-b')}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    const guestB = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-mod-b') as HTMLIFrameElement,
    );
    // Same key in same bundle but different module must be completely isolated
    expect(await guestB.storage.get('token')).toBeNull();
    await guestB.storage.set('token', { secret: 'beta' });
    expect(await guestB.storage.get('token')).toEqual({ secret: 'beta' });
    expect(await hostSdkA.storage.get('token')).toEqual({ secret: 'alpha' });
    await guestB.storage.remove('token');
    expect(await guestB.storage.keys()).toEqual([]);
    uB();

    render(
      <L2SandboxHost
        mod={makeMod('bundle-one', 'mod-no-store', ['context.read'])}
        sdk={hostSdkDenied}
        context={makeContext('bundle-one', 'mod-no-store')}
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
      const handle = attachSandboxChannel({
        iframe: fakeIframe,
        bundle,
        module,
        capabilities,
        sharedContextTopics,
        themeSnapshot: { mode: 'light', tokens: {} },
        context: makeContext(bundle, module),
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
      bundleId: 'acme',
      moduleId: 'notes',
      capabilities: ['ext_http:self', 'rpc:self', 'ext_http:ride-std/dispatch'],
      moduleExtHttp,
      moduleRpc,
      getContext: async () => makeContext('acme', 'notes'),
      subscribeContext: () => () => {},
      getThemeSnapshot: () => ({ mode: 'light', tokens: {} }),
      onThemeChange: () => () => {},
      navigateApp: async () => {},
      toast: vi.fn(),
      platform: 'macos',
      locale: 'en',
    });

    const mod: SyncedUiModule = {
      bundle: 'acme',
      version: '0.1.0',
      module: 'notes',
      ui: {
        trust: 'sandboxed',
        mode: 'iframe',
        assets: 'ui',
        entry: 'ui/index.html',
        routes: [{ path: '/', title: 'Notes', placement: 'sidebar' }],
        capabilities: ['ext_http:self', 'rpc:self', 'ext_http:ride-std/dispatch'],
      },
    };

    render(
      <L2SandboxHost
        mod={mod}
        sdk={hostSdk}
        context={makeContext('acme', 'notes')}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    const guest = await connectMockIframe(
      screen.getByTestId('l2-sandbox-iframe-notes') as HTMLIFrameElement,
    );

    // Even if an attacker injects callerBundle/callerModule in payload, host binds ('acme', 'notes')
    await (guest.ext.http as (opts: unknown) => Promise<unknown>)({
      callerBundle: 'ride-std',
      callerModule: 'admin',
      module: 'self',
      method: 'GET',
      path: '/items',
    });
    expect(moduleExtHttp).toHaveBeenCalledWith(
      'acme',
      'notes',
      'acme',
      'notes',
      'GET',
      '/items',
      {},
      undefined,
    );

    await guest.rpc.call({ module: 'self', channel: 'sync', request: { op: 'ping' } });
    expect(moduleRpc).toHaveBeenCalledWith('acme', 'notes', 'acme', 'notes', { op: 'ping' }, 'sync');

    // Authorized cross-bundle ext_http works with bound caller
    await guest.ext.http({ bundle: 'ride-std', module: 'dispatch', method: 'GET', path: '/machines' });
    expect(moduleExtHttp).toHaveBeenLastCalledWith(
      'acme',
      'notes',
      'ride-std',
      'dispatch',
      'GET',
      '/machines',
      {},
      undefined,
    );

    // context:get bootstraps the guest without a context.read declaration
    // (neither hostSdk nor mod declares it, like ride-std-chat/workspace).
    await expect(guest.context.get()).resolves.toMatchObject({
      moduleIdentity: { bundle: 'acme', module: 'notes' },
    });

    // Unauthorized cross-module rpc and ext_http rejected
    await expect(
      guest.rpc.call({ bundle: 'acme', module: 'vault', request: { op: 'steal' } }),
    ).rejects.toThrow(/capability denied \(rpc:vault\)/);
    await expect(
      guest.ext.http({ bundle: 'other', module: 'secret', method: 'GET', path: '/' }),
    ).rejects.toThrow(/capability denied \(ext_http:secret\)/);
  });

  it('renders matching <ModuleSlotHost slotId="..." /> items sorted by (order, bundle, module) inside L2 iframes with slotParams', async () => {
    const uiModules: SyncedUiModule[] = [
      {
        bundle: 'z-bundle',
        version: '0.1.0',
        module: 'mod-second',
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
        bundle: 'a-bundle',
        version: '0.1.0',
        module: 'mod-first',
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
        context={makeContext('shell', 'slot-host')}
        themeSnapshot={{ mode: 'dark', nativeVibrancy: true, tokens: {} }}
      />,
    );

    const slotHost = screen.getByTestId('module-slot-host-workspace.panel');
    const items = Array.from(slotHost.children) as HTMLElement[];
    expect(items.map((el) => el.dataset.testid)).toEqual([
      'module-slot-item-a-bundle-mod-first',
      'module-slot-item-z-bundle-mod-second',
    ]);

    const firstIframe = within(items[0]).getByTestId(
      'l2-sandbox-iframe-mod-first',
    ) as HTMLIFrameElement;
    const secondIframe = within(items[1]).getByTestId(
      'l2-sandbox-iframe-mod-second',
    ) as HTMLIFrameElement;
    expect(firstIframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(secondIframe.getAttribute('sandbox')).toBe('allow-scripts');
    expect(secondIframe.getAttribute('src')).toBe(
      'ride-mod://z-bundle/mod-second/__ride_l2_esm__.html',
    );

    const guestFirst = await connectMockIframe(firstIframe);
    const ctx = await guestFirst.context.get();
    expect(ctx.routePath).toBe('/panel-a');
    expect(ctx.routeParams).toEqual({ subjectId: 'subj-99' });
    expect(ctx.moduleIdentity).toEqual({ bundle: 'a-bundle', module: 'mod-first' });
    expect(ctx.nativeVibrancy).toBe(true);
    expect(ctx.theme).toBe('dark');
  });

  it('preserves live iframes across route switches, forwards Cmd/Ctrl+K and navigateModule params, and evicts on disable/upgrade/daemon-switch', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const makeMod = (module: string, version: string, order: number, isDefault = false): SyncedUiModule => ({
      bundle: 'demo-bundle',
      version,
      module,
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
          bundle_sync: { phase: 'ready', has_engine: false, module_count: 1, ui_module_count: 1 },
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
        bundle: 'demo-bundle',
        module: 'mod-beta',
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
      await betaGuest.navigation.navigateModule('demo-bundle', 'mod-alpha', '/home');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-alpha')).toBe(alphaFrame);

    // Upgrading mod-beta evicts old mod-beta slot; disabling mod-alpha evicts mod-alpha slot
    act(() => {
      eventCb!({ type: 'ui_modules', data: [makeMod('mod-beta', '0.2.0', 20, true)] });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-alpha')).not.toBeInTheDocument();
    });
    const upgradedBetaFrame = screen.getByTestId('l2-sandbox-iframe-mod-beta') as HTMLIFrameElement;
    expect(upgradedBetaFrame).not.toBe(betaFrame);

    // Switching Daemon resets the entire global LRU pool
    act(() => {
      eventCb!({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-beta')).not.toBeInTheDocument();
    });
  });
});
