import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import {
  createSandboxClientSdk,
  resolveL2ModuleEntry,
  type HostEventFrame,
  type PrefsSnapshot,
  type SyncedUiModule,
} from '@ride/sdk';
import { SandboxPoolManager, type SandboxSlot } from '../microfrontends/SandboxPoolManager';

function makeMod(
  bundle: string,
  module: string,
  version: string,
  uiSha: string,
  title: string,
  extra: Partial<SyncedUiModule['ui']> = {},
): SyncedUiModule {
  return {
    bundle,
    version,
    module,
    ui_sha256: uiSha,
    ui: {
      trust: 'sandboxed',
      mode: 'esm',
      assets: 'ui',
      entry: 'ui/entry.js',
      capabilities: ['context.read', 'topic:read:*', 'topic:write:*'],
      shared_context_topics: ['ride-std.active-agent'],
      routes: [
        {
          path: '/main',
          title,
          placement: 'sidebar',
          is_default: bundle === 'alpha-bundle',
        },
      ],
      slots: [],
      ...extra,
    },
  };
}

function makeBridge(
  initialMods: SyncedUiModule[],
  onEventCb: (cb: (frame: HostEventFrame) => void) => void,
): HostBridge {
  const prefs: PrefsSnapshot = {
    theme: 'light',
    locale: 'zh',
    daemons: [],
    current: '',
    token: '',
  };
  return {
    prefsLoad: vi.fn().mockResolvedValue(prefs),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: initialMods.length,
      url: 'http://127.0.0.1:17433',
      bundle_sync: {
        phase: 'ready',
        module_count: initialMods.length,
        ui_module_count: initialMods.length,
      },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: initialMods.length,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: initialMods.length, ui_module_count: initialMods.length },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({ name: 'alpha-bundle', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ name: 'alpha-bundle', version: '0.1.0', enabled: true, pending: [] }),
    bundleUpgrade: vi.fn().mockResolvedValue({ name: 'alpha-bundle', version: '0.2.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ name: 'alpha-bundle', version: '0.1.0', enabled: true, pending: [] }),
    bundleRemove: vi.fn().mockResolvedValue({}),
    bundlesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue(initialMods),
    syncBundles: vi.fn().mockResolvedValue({
      phase: 'ready',
      module_count: initialMods.length,
      ui_module_count: initialMods.length,
    }),
    subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
      onEventCb(cb);
    }),
    pickBundleArchive: vi.fn().mockResolvedValue(null),
    moduleExtHttp: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: {} }),
    moduleRpc: vi.fn().mockResolvedValue({}),
  };
}

describe('Phase 4 & 5 UI hot-swap & cache busting', () => {
  it('appends ?v=<ui_sha256> to both iframeSrc and entryUrl for cache isolation', () => {
    const modV1 = makeMod('ride-std', 'ride-std-persona', '0.1.0', 'sha256-v1', 'Persona');
    const resolvedMac = resolveL2ModuleEntry(modV1, 'macos');
    expect(resolvedMac.iframeSrc).toBe(
      'ride-mod://ride-std/ride-std-persona/__ride_l2_esm__.html?v=sha256-v1',
    );
    expect(resolvedMac.entryUrl).toBe(
      'ride-mod://ride-std/ride-std-persona/entry.js?v=sha256-v1',
    );
    const resolvedWin = resolveL2ModuleEntry(modV1, 'windows');
    expect(resolvedWin.iframeSrc).toBe(
      'https://ride-mod.localhost/ride-std/ride-std-persona/__ride_l2_esm__.html?v=sha256-v1',
    );
    expect(resolvedWin.entryUrl).toBe(
      'https://ride-mod.localhost/ride-std/ride-std-persona/entry.js?v=sha256-v1',
    );

    const resolvedAndroidDev = resolveL2ModuleEntry(modV1, 'android', 'http://tauri.localhost');
    expect(resolvedAndroidDev.iframeSrc).toBe(
      'http://ride-mod.localhost/ride-std/ride-std-persona/__ride_l2_esm__.html?v=sha256-v1',
    );
    expect(resolvedAndroidDev.entryUrl).toBe(
      'http://ride-mod.localhost/ride-std/ride-std-persona/entry.js?v=sha256-v1',
    );

    const resolvedAndroidRelease = resolveL2ModuleEntry(
      modV1,
      'android',
      'https://tauri.localhost',
    );
    expect(resolvedAndroidRelease.iframeSrc).toBe(
      'https://ride-mod.localhost/ride-std/ride-std-persona/__ride_l2_esm__.html?v=sha256-v1',
    );
    expect(resolvedAndroidRelease.entryUrl).toBe(
      'https://ride-mod.localhost/ride-std/ride-std-persona/entry.js?v=sha256-v1',
    );
  });

  it('partially hot-replaces only changed module slots and preserves TopicBroker state', () => {
    const manager = new SandboxPoolManager(8, {
      themeSnapshot: { mode: 'light', nativeVibrancy: false, tokens: {} },
      locale: 'zh',
      platform: 'macos',
      baseContext: {
        daemonUrl: 'http://127.0.0.1:17433',
        daemonConnected: true,
        moduleIdentity: { bundle: 'shell', module: 'host' },
        routePath: '/main',
        routeParams: {},
        theme: 'light',
        locale: 'zh',
        nativeVibrancy: false,
      },
    });

    const alphaV1 = makeMod('alpha-bundle', 'alpha', '0.1.0', 'sha-a-1', 'Alpha');
    const betaV1 = makeMod('beta-bundle', 'beta', '0.1.0', 'sha-b-1', 'Beta');

    const slotA1 = manager.activate({
      key: 'route:alpha-bundle:alpha',
      scope: 'route',
      mod: alphaV1,
      subPath: '/main',
    });
    const slotB1 = manager.activate({
      key: 'route:beta-bundle:beta',
      scope: 'route',
      mod: betaV1,
      subPath: '/main',
    });
    const pushContext = vi.fn();
    const disposeA = vi.fn();
    slotA1.channel = {
      pushContext: vi.fn(),
      pushTheme: vi.fn(),
      pushLocale: vi.fn(),
      pushSubPath: vi.fn(),
      pushTopic: vi.fn(),
      pushInsets: vi.fn(),
      pushTopAction: vi.fn(),
      dispose: disposeA,
    };
    slotB1.channel = {
      pushContext,
      pushTheme: vi.fn(),
      pushLocale: vi.fn(),
      pushSubPath: vi.fn(),
      pushTopic: vi.fn(),
      pushInsets: vi.fn(),
      pushTopAction: vi.fn(),
      dispose: vi.fn(),
    };
    manager.topicBroker.publish('ride-std.active-agent', { agentId: 'agent-42' });

    // Upgrade alpha to v2 while beta only updates route title (same version & ui_sha256)
    const alphaV2 = makeMod('alpha-bundle', 'alpha', '0.2.0', 'sha-a-2', 'Alpha v2');
    const betaMeta = makeMod('beta-bundle', 'beta', '0.1.0', 'sha-b-1', 'Beta Renamed');
    manager.reconcileModules([alphaV2, betaMeta]);

    expect(disposeA).toHaveBeenCalledTimes(1);
    const remaining = manager.getSlots('route');
    expect(remaining).toHaveLength(1);
    expect(remaining[0]).toBe(slotB1);
    expect(remaining[0].mountSeq).toBe(slotB1.mountSeq);
    expect(remaining[0].mod.ui.routes[0].title).toBe('Beta Renamed');
    expect(pushContext).toHaveBeenCalledTimes(1);
    expect(manager.topicBroker.get('ride-std.active-agent')).toEqual({ agentId: 'agent-42' });

    const slotA2 = manager.activate({
      key: 'route:alpha-bundle:alpha',
      scope: 'route',
      mod: alphaV2,
      subPath: '/main',
    });
    expect(slotA2.mountSeq).toBeGreaterThan(slotA1.mountSeq);
    expect(slotA2.src).toContain('?v=sha-a-2');
    expect(slotA2.entryUrl).toContain('?v=sha-a-2');

    manager.resetForDaemonSwitch();
  });

  it('notifies slot-disposed listeners on reconcile replacement and activate replacement', () => {
    const manager = new SandboxPoolManager(4, {
      themeSnapshot: { mode: 'light', nativeVibrancy: false, tokens: {} },
      locale: 'en',
      platform: 'android',
      baseContext: {
        daemonUrl: 'http://127.0.0.1:17433',
        daemonConnected: true,
        moduleIdentity: { bundle: 'shell', module: 'host' },
        routePath: '/',
        routeParams: {},
        theme: 'light',
        locale: 'en',
        nativeVibrancy: false,
      },
    });
    const disposed: SandboxSlot[] = [];
    const unsubscribe = manager.onSlotDisposed((slot) => disposed.push(slot));

    const v1 = makeMod('demo', 'notes', '0.1.0', 'sha-1', 'Notes');
    const slotV1 = manager.activate({ key: 'main:demo/notes', scope: 'main', mod: v1, subPath: '/' });
    const v2 = makeMod('demo', 'notes', '0.2.0', 'sha-2', 'Notes');
    manager.reconcileModules([v2]);
    expect(disposed).toEqual([slotV1]);
    expect(manager.getSlots('main')).toHaveLength(0);

    const slotV2 = manager.activate({ key: 'main:demo/notes', scope: 'main', mod: v2, subPath: '/' });
    const v3 = makeMod('demo', 'notes', '0.3.0', 'sha-3', 'Notes');
    manager.activate({ key: 'main:demo/notes', scope: 'main', mod: v3, subPath: '/' });
    expect(disposed).toEqual([slotV1, slotV2]);

    unsubscribe();
    manager.resetForDaemonSwitch();
    expect(disposed).toEqual([slotV1, slotV2]);
    manager.dispose();
  });

  it('keeps Layer 2 alive on bundle_modules_updated + runtime sync warning and updates routes cleanly', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;

    const alphaV1 = makeMod('alpha-bundle', 'alpha', '0.1.0', 'sha-a-1', 'Alpha V1');
    const betaV1 = makeMod('beta-bundle', 'beta', '0.1.0', 'sha-b-1', 'Beta V1');
    const bridge = makeBridge([alphaV1, betaV1], (cb) => {
      eventCb = cb;
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('top-fab-bar')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('nav-drawer-panel')).toHaveTextContent('Alpha V1');
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();

    // Runtime bundle_sync error must NOT kick user back to Layer 1 BootScreen
    act(() => {
      eventCb?.({
        type: 'bundle_sync',
        data: { phase: 'error', message: 'network hiccup' },
      });
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(screen.getByTestId('nav-drawer-panel')).toHaveTextContent('Alpha V1');

    // Disable alpha via bundle_modules_updated while keeping beta -> switches cleanly without BootScreen
    act(() => {
      eventCb?.({
        type: 'bundle_modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_bundles: ['alpha-bundle'],
          ui_modules: [betaV1],
          warning: 'partial fault',
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('nav-drawer-panel')).not.toHaveTextContent('Alpha V1');
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(screen.getByTestId('nav-drawer-panel')).toHaveTextContent('Beta V1');
  });

  it('clears the main top-bar declaration as soon as the declaring iframe hot-reloads', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-bundle', 'alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {
      capabilities: ['context.read', 'layout.topbar'],
    });
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-alpha')).toBeInTheDocument();
    });

    const iframe = screen.getByTestId('l2-sandbox-iframe-alpha') as HTMLIFrameElement;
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

    guestSdk.layout.topBar?.setTopBar({
      title: 'Agent Alpha',
      primaryAction: { id: 'alpha:new', label: 'New alpha', icon: 'plus' },
    });
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Agent Alpha');
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'alpha:new');

    const alphaV2 = makeMod('alpha-bundle', 'alpha', '0.2.0', 'sha-a-2', 'Alpha V1', {
      capabilities: ['context.read', 'layout.topbar'],
    });
    act(() => {
      eventCb?.({ type: 'ui_modules', data: [alphaV2] });
    });

    await waitFor(() => {
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Alpha V1');
    });
    expect(screen.queryByTestId('top-fab-action')).not.toBeInTheDocument();
  });

  it('restores the warm slot top-bar declaration on nav round-trip without re-declaring', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const alpha = makeMod('alpha-bundle', 'alpha', '0.1.0', 'sha-a-1', 'Alpha', {
      capabilities: ['context.read', 'layout.topbar'],
    });
    const beta = makeMod('beta-bundle', 'beta', '0.1.0', 'sha-b-1', 'Beta', {
      capabilities: ['context.read', 'layout.topbar'],
    });
    const bridge = makeBridge([alpha, beta], () => {});

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-alpha')).toBeInTheDocument();
    });

    const handshake = async (module: string) => {
      const iframe = screen.getByTestId('l2-sandbox-iframe-' + module) as HTMLIFrameElement;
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
      return { iframe, guestSdk: await guestPromise };
    };

    const { iframe: alphaIframe, guestSdk: alphaSdk } = await handshake('alpha');
    alphaSdk.layout.topBar?.setTopBar({
      title: 'Agent Alpha',
      titleActionId: 'alpha:switch',
      primaryAction: { id: 'alpha:new', label: 'New alpha', icon: 'plus' },
    });
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Agent Alpha');
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'alpha:new');

    // Switch to beta and declare its own top bar.
    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await user.click(await screen.findByTestId('nav-drawer-item-mod:beta-bundle/beta:/main'));
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-beta')).toBeInTheDocument();
    });
    const { guestSdk: betaSdk } = await handshake('beta');
    betaSdk.layout.topBar?.setTopBar({
      title: 'Beta Title',
      primaryAction: { id: 'beta:new', label: 'New beta', icon: 'plus' },
    });
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Beta Title');
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'beta:new');

    // Round-trip back to alpha: the warm iframe is reused as-is (same
    // DOM node, no reload, no second setTopBar call), yet its title
    // capsule and primary FAB must come back exactly as declared.
    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await user.click(await screen.findByTestId('nav-drawer-item-mod:alpha-bundle/alpha:/main'));
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Agent Alpha');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-alpha')).toBe(alphaIframe);
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'alpha:new');
    // Interactive capsule (chevron) restored, not the static fallback.
    expect(screen.getByTestId('top-fab-title').querySelector('svg')).not.toBeNull();
  });
});
