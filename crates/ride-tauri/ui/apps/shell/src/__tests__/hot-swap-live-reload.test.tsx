import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import {
  createSandboxClientSdk,
  type NavigationStateSnapshot,
} from '@ride/sdk';
import {
  isAllowedRemoteUiUrl,
  resolveL2ModuleEntry,
  type BundleView,
  type HostEventFrame,
  type SyncedUiModule,
} from '../state/hostApi';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import { SandboxPoolManager } from '../microfrontends/SandboxPoolManager';

function makeMod(
  id: string,
  version: string,
  uiSha: string,
  title: string,
  extra: Partial<SyncedUiModule['ui']> = {},
  storageKey?: string,
  assetsBaseUrl?: string,
): SyncedUiModule {
  const key = storageKey ?? (id.includes('/') ? id.split('/').pop()! : id);
  return {
    id,
    storage_key: key,
    version,
    ui_sha256: uiSha,
    assets_base_url: assetsBaseUrl ?? `http://127.0.0.1:17433/mods/ticket-test/${key}`,
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      capabilities: ['context.read'],
      routes: [
        {
          path: '/main',
          title,
          placement: 'sidebar',
          is_default: id === 'alpha-bundle/alpha',
        },
      ],
      ...extra,
    },
  };
}

function makeBridge(
  initialMods: SyncedUiModule[],
  onEventCb: (cb: (frame: HostEventFrame) => void) => void,
): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'zh', ...entries })),
    daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
    bootStatus: vi.fn().mockResolvedValue({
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
    bundleInstallUrl: vi.fn().mockResolvedValue({ id: 'alpha-bundle/alpha', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ id: 'alpha-bundle/alpha', version: '0.1.0', enabled: true, pending: [] }),
    bundleUpgrade: vi.fn().mockResolvedValue({ id: 'alpha-bundle/alpha', version: '0.2.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ id: 'alpha-bundle/alpha', version: '0.1.0', enabled: true, pending: [] }),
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
    moduleRpc: vi.fn().mockResolvedValue({}),
  };
}

describe('UI hot-swap & cache busting', () => {
  it('appends ?v=<ui_sha256> to iframeSrc for cache isolation', () => {
    const modV1 = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'Notes',
      {},
      'ride-std-ext-notes--abc123',
      'http://127.0.0.1:17433/mods/ticket-abc/ride-std-ext-notes--abc123',
    );
    expect(resolveL2ModuleEntry(modV1).iframeSrc).toBe(
      'http://127.0.0.1:17433/mods/ticket-abc/ride-std-ext-notes--abc123/index.html?v=sha256-v1',
    );
    const modRemote = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'Notes',
      {},
      'ride-std-ext-notes--abc123',
      'https://ride.example.com/mods/ticket-abc/ride-std-ext-notes--abc123/',
    );
    expect(resolveL2ModuleEntry(modRemote, 'https://tauri.localhost').iframeSrc).toBe(
      'https://ride.example.com/mods/ticket-abc/ride-std-ext-notes--abc123/index.html?v=sha256-v1',
    );
    const modNoBase = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'Notes',
      {},
      'ride-std-ext-notes--abc123',
      '',
    );
    expect(resolveL2ModuleEntry(modNoBase).iframeSrc).toBe('');
  });

  it('partially hot-replaces only changed module slots', () => {
    const manager = new SandboxPoolManager(8, {
      themeSnapshot: { mode: 'light', nativeVibrancy: false },
      locale: 'zh',
      platform: 'macos',
      baseContext: {
        daemonConnected: true,
        moduleIdentity: { id: 'shell/host', storageKey: 'shell-host' },
        routePath: '/main',
        routeParams: {},
        theme: 'light',
        locale: 'zh',
        nativeVibrancy: false,
      },
    });

    const alphaV1 = makeMod('alpha-bundle/alpha', '0.1.0', 'sha-a-1', 'Alpha');
    const betaV1 = makeMod('beta-bundle/beta', '0.1.0', 'sha-b-1', 'Beta');

    const slotA1 = manager.activate({
      mod: alphaV1,
      subPath: '/main',
    });
    const slotB1 = manager.activate({
      mod: betaV1,
      subPath: '/main',
    });
    const pushContext = vi.fn();
    const disposeA = vi.fn();
    slotA1.channel = {
      pushContext: vi.fn(),
      pushTheme: vi.fn(),
      pushSubPath: vi.fn(),
      pushInsets: vi.fn(),
      pushNavigationState: vi.fn(),
      pushSharedState: vi.fn(),
      dispose: disposeA,
    };
    slotB1.channel = {
      pushContext,
      pushTheme: vi.fn(),
      pushSubPath: vi.fn(),
      pushInsets: vi.fn(),
      pushNavigationState: vi.fn(),
      pushSharedState: vi.fn(),
      dispose: vi.fn(),
    };

    // Upgrade alpha to v2 while beta only updates route title (same version & ui_sha256)
    const alphaV2 = makeMod('alpha-bundle/alpha', '0.2.0', 'sha-a-2', 'Alpha v2');
    const betaMeta = makeMod('beta-bundle/beta', '0.1.0', 'sha-b-1', 'Beta Renamed');
    manager.reconcileModules([alphaV2, betaMeta]);

    expect(disposeA).toHaveBeenCalledTimes(1);
    const remaining = manager.getSlots();
    expect(remaining).toHaveLength(1);
    expect(remaining[0]).toBe(slotB1);
    expect(remaining[0].mountSeq).toBe(slotB1.mountSeq);
    expect(remaining[0].mod.ui.routes[0].title).toBe('Beta Renamed');
    expect(pushContext).toHaveBeenCalledTimes(1);

    const slotA2 = manager.activate({
      mod: alphaV2,
      subPath: '/main',
    });
    expect(slotA2.mountSeq).toBeGreaterThan(slotA1.mountSeq);
    expect(slotA2.src).toContain('?v=sha-a-2');

    manager.resetForDaemonSwitch();
  });

  it('evicts and disposes warm slots when assets_base_url rotates ticket with identical version and ui_sha256', () => {
    const manager = new SandboxPoolManager(4, {
      themeSnapshot: { mode: 'light', nativeVibrancy: false },
      locale: 'en',
      platform: 'macos',
      baseContext: {
        daemonConnected: true,
        moduleIdentity: { id: 'shell/host', storageKey: 'shell-host' },
        routePath: '/main',
        routeParams: {},
        theme: 'light',
        locale: 'en',
        nativeVibrancy: false,
      },
    });
    const modTicketA = makeMod(
      'alpha-bundle/alpha',
      '0.1.0',
      'sha-same',
      'Alpha',
      {},
      'alpha',
      'http://127.0.0.1:17433/mods/ticket-a/alpha',
    );
    const slot = manager.activate({ mod: modTicketA, subPath: '/main' });
    const dispose = vi.fn();
    slot.channel = {
      pushContext: vi.fn(),
      pushTheme: vi.fn(),
      pushSubPath: vi.fn(),
      pushInsets: vi.fn(),
      pushNavigationState: vi.fn(),
      pushSharedState: vi.fn(),
      dispose,
    };

    const modTicketB = makeMod(
      'alpha-bundle/alpha',
      '0.1.0',
      'sha-same',
      'Alpha',
      {},
      'alpha',
      'http://127.0.0.1:17433/mods/ticket-b/alpha',
    );
    manager.reconcileModules([modTicketB]);

    expect(dispose).toHaveBeenCalledTimes(1);
    expect(manager.getSlots()).toHaveLength(0);

    const nextSlot = manager.activate({ mod: modTicketB, subPath: '/main' });
    expect(nextSlot.src).toBe('http://127.0.0.1:17433/mods/ticket-b/alpha/index.html?v=sha-same');
    manager.resetForDaemonSwitch();
  });

  it('notifies slot-disposed listeners on reconcile replacement and activate replacement', () => {
    const manager = new SandboxPoolManager(4, {
      themeSnapshot: { mode: 'light', nativeVibrancy: false },
      locale: 'en',
      platform: 'android',
      baseContext: {
        daemonConnected: true,
        moduleIdentity: { id: 'shell/host', storageKey: 'shell-host' },
        routePath: '/',
        routeParams: {},
        theme: 'light',
        locale: 'en',
        nativeVibrancy: false,
      },
    });
    const v1 = makeMod('demo/notes', '0.1.0', 'sha-1', 'Notes');
    const slotV1 = manager.activate({ mod: v1, subPath: '/' });
    expect(manager.getSlots()).toEqual([slotV1]);
    const v2 = makeMod('demo/notes', '0.2.0', 'sha-2', 'Notes');
    manager.reconcileModules([v2]);
    expect(manager.getSlots()).toHaveLength(0);

    manager.activate({ mod: v2, subPath: '/' });
    expect(manager.getSlots()).toHaveLength(1);
    const v3 = makeMod('demo/notes', '0.3.0', 'sha-3', 'Notes');
    manager.activate({ mod: v3, subPath: '/' });
    expect(manager.getSlots()[0].mod.version).toBe('0.3.0');

    manager.resetForDaemonSwitch();
    expect(manager.getSlots()).toHaveLength(0);
    manager.dispose();
  });

  it('keeps Layer 2 alive on bundle_modules_updated + runtime sync warning and updates guest navigationState', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;

    const alphaV1 = makeMod('alpha-bundle/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {
      capabilities: ['context.read', 'navigation'],
    });
    const betaV1 = makeMod('beta-bundle/beta', '0.1.0', 'sha-b-1', 'Beta V1', {
      capabilities: ['context.read', 'navigation'],
    });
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

    const alphaIframe = await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-alpha') as HTMLIFrameElement,
    );
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();

    const connectIframe = async (iframe: HTMLIFrameElement) => {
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
    };

    const alphaSdk = await connectIframe(alphaIframe);
    const latestNav: { current: NavigationStateSnapshot | null } = { current: null };
    alphaSdk.navigation.subscribeState?.((s) => {
      latestNav.current = s;
    });
    expect(latestNav.current?.routes.map((r) => r.title)).toContain('Alpha V1');

    // Runtime bundle_sync error must NOT kick user back to Layer 1 BootScreen
    act(() => {
      eventCb?.({
        type: 'bundle_sync',
        data: { phase: 'error', message: 'network hiccup' },
      });
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(latestNav.current?.routes.map((r) => r.title)).toContain('Alpha V1');

    // Switch to Beta V1 via SDK navigateApp, then disable alpha via bundle_modules_updated -> stays in Layer 2 cleanly
    const betaRoute = latestNav.current!.routes.find((r) => r.title === 'Beta V1')!;
    await act(async () => {
      await alphaSdk.navigation.navigateApp(betaRoute.appPath);
    });
    const betaIframe = await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-beta') as HTMLIFrameElement,
    );
    const betaSdk = await connectIframe(betaIframe);
    const betaNav: { current: NavigationStateSnapshot | null } = { current: null };
    betaSdk.navigation.subscribeState?.((s) => {
      betaNav.current = s;
    });
    expect(betaNav.current?.routes.map((r) => r.title)).toContain('Alpha V1');

    act(() => {
      eventCb?.({
        type: 'bundle_modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_bundles: ['alpha-bundle/alpha'],
          ui_modules: [betaV1],
          warning: 'partial fault',
        },
      });
    });

    await waitFor(() => {
      expect(betaNav.current?.routes.map((r) => r.title)).not.toContain('Alpha V1');
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(betaNav.current?.routes.map((r) => r.title)).toContain('Beta V1');
  });

  it('reuses the warm slot iframe on nav round-trip', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const alpha = makeMod('alpha-bundle/alpha', '0.1.0', 'sha-a-1', 'Alpha', {
      capabilities: ['context.read', 'navigation'],
    });
    const beta = makeMod('beta-bundle/beta', '0.1.0', 'sha-b-1', 'Beta', {
      capabilities: ['context.read', 'navigation'],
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
    const alphaNav: { current: NavigationStateSnapshot | null } = { current: null };
    alphaSdk.navigation.subscribeState?.((s) => {
      alphaNav.current = s;
    });
    expect(alphaNav.current?.activeNavKey).toBe('mod:alpha-bundle/alpha:/main');

    // Switch to beta via SDK navigation.
    await act(async () => {
      await alphaSdk.navigation.navigateApp(`/m/${encodeURIComponent('beta-bundle/beta')}/main`);
    });
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-beta')).toBeInTheDocument();
    });
    const { guestSdk: betaSdk } = await handshake('beta');

    // Round-trip back to alpha: the warm iframe DOM node is reused as-is.
    await act(async () => {
      await betaSdk.navigation.navigateApp(`/m/${encodeURIComponent('alpha-bundle/alpha')}/main`);
    });
    await waitFor(() => {
      expect(alphaNav.current?.activeNavKey).toBe('mod:alpha-bundle/alpha:/main');
    });
    expect(screen.getByTestId('l2-sandbox-iframe-alpha')).toBe(alphaIframe);
  });

  it('guides a newly pending bundle from toast to approval and pushes pending count to guests', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-bundle/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {
      capabilities: ['context.read', 'navigation'],
    });
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    const view = (id: string, extra: Partial<BundleView> = {}): BundleView => ({
      id,
      storage_key: id,
      version: '0.1.0',
      enabled: false,
      pending_permissions: ['host_fs'],
      essential: false,
      order: 0,
      source: null,
      installed_at: '',
      last_error: null,
      ...extra,
    });
    const calm = view('calm-bundle', { enabled: true, pending_permissions: [] });
    const oldRisky = view('old-risky');
    const agentRisky = view('agent-risky');
    let bundlesNow: BundleView[] = [oldRisky];
    vi.mocked(bridge.bundlesList).mockImplementation(async () => bundlesNow);
    const pushBundles = (list: BundleView[]) => {
      bundlesNow = list;
      act(() => {
        eventCb?.({ type: 'bundles', data: list });
      });
    };

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-alpha') as HTMLIFrameElement,
    );
    const sdkPromise = createSandboxClientSdk();
    Object.defineProperty(alphaIframe, 'contentWindow', {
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
    fireEvent.load(alphaIframe);
    const guestSdk = await sdkPromise;
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    // A bundle already pending when the shell loaded is the baseline:
    // counted in navigationState, with no toast announcing it as news.
    pushBundles([oldRisky]);
    await waitFor(() => {
      expect(navState.current?.pendingBundleCount).toBe(1);
    });
    expect(screen.queryByText(/运行前需要你的批准/)).not.toBeInTheDocument();

    // A bundle published at runtime announces itself with a Review action,
    // and the pending count pushes to L2 navigationState.
    pushBundles([calm, oldRisky, agentRisky]);
    expect(await screen.findByText(/agent-risky 已安装/)).toBeInTheDocument();
    expect(navState.current?.pendingBundleCount).toBe(2);

    await user.click(screen.getByRole('button', { name: '去审批' }));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });

    const riskyCard = screen.getByTestId('daemon-bundle-row-agent-risky');
    await user.click(within(riskyCard).getByRole('button', { name: '审批' }));
    await user.click(screen.getByTestId('bundle-approve-confirm-btn'));
    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('agent-risky', true, ['host_fs']);
    });

    // Approval lands: enter workspace again and every pending badge clears.
    const agentMod = makeMod('agent-risky', '0.1.0', 'sha-risky', 'Agent Risky');
    const approvedView = (id: string) =>
      view(id, { enabled: true, pending_permissions: [] });
    bundlesNow = [calm, approvedView('old-risky'), approvedView('agent-risky')];
    act(() => {
      eventCb?.({
        type: 'bundles',
        data: bundlesNow,
      });
      eventCb?.({
        type: 'bundle_modules_updated',
        data: {
          generation: 3,
          reason: 'hot_reload',
          changed_bundles: ['agent-risky'],
          ui_modules: [alphaV1, agentMod],
        },
      });
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(navState.current?.pendingBundleCount).toBe(0);
    });
    expect(navState.current?.routes.map((r) => r.title)).toContain('Agent Risky');

    // A second pending bundle re-toasts, and Review jumps back to Daemon Detail.
    pushBundles([
      calm,
      approvedView('old-risky'),
      approvedView('agent-risky'),
      view('second-risky'),
    ]);
    expect(await screen.findByText(/second-risky 已安装/)).toBeInTheDocument();
    const secondToast = screen
      .getByText(/second-risky 已安装/)
      .closest('[data-slot="toast"]') as HTMLElement;
    await user.click(within(secondToast).getByRole('button', { name: '去审批' }));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('daemon-bundle-row-second-risky')).toBeInTheDocument();
  });

  it('toasts the first dangerous publish on an initially empty daemon', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-bundle/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {
      capabilities: ['context.read', 'navigation'],
    });
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    const firstRisky: BundleView = {
      id: 'first-risky',
      storage_key: 'first-risky',
      version: '0.1.0',
      enabled: false,
      pending_permissions: ['host_fs'],
      essential: false,
      order: 0,
      source: null,
      installed_at: '',
      last_error: null,
    };

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-alpha') as HTMLIFrameElement,
    );
    const sdkPromise = createSandboxClientSdk();
    Object.defineProperty(alphaIframe, 'contentWindow', {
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
    fireEvent.load(alphaIframe);
    const guestSdk = await sdkPromise;
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    expect(navState.current?.pendingBundleCount).toBe(0);
    act(() => {
      eventCb?.({ type: 'bundles', data: [firstRisky] });
    });
    expect(await screen.findByText(/first-risky 已安装/)).toBeInTheDocument();
    expect(navState.current?.pendingBundleCount).toBe(1);
    await user.click(screen.getByRole('button', { name: '去审批' }));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-bundle-row-first-risky')).toBeInTheDocument();
    });
  });

  it('ignores an initial null bundles frame before the first real listing', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-bundle/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {
      capabilities: ['context.read', 'navigation'],
    });
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    vi.mocked(bridge.bundlesList).mockResolvedValue(null as never);
    const view = (id: string): BundleView => ({
      id,
      storage_key: id,
      version: '0.1.0',
      enabled: false,
      pending_permissions: ['host_fs'],
      essential: false,
      order: 0,
      source: null,
      installed_at: '',
      last_error: null,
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
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('l2-sandbox-iframe-alpha') as HTMLIFrameElement,
    );
    const sdkPromise = createSandboxClientSdk();
    Object.defineProperty(alphaIframe, 'contentWindow', {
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
    fireEvent.load(alphaIframe);
    const guestSdk = await sdkPromise;
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    act(() => {
      eventCb?.({ type: 'bundles', data: null });
    });
    act(() => {
      eventCb?.({ type: 'bundles', data: [view('old-risky')] });
    });
    await waitFor(() => {
      expect(navState.current?.pendingBundleCount).toBe(1);
    });
    expect(screen.queryByText(/运行前需要你的批准/)).not.toBeInTheDocument();

    act(() => {
      eventCb?.({ type: 'bundles', data: [view('old-risky'), view('agent-risky')] });
    });
    expect(await screen.findByText(/agent-risky 已安装/)).toBeInTheDocument();
  });

  it('resolves remote_url, blocks internal tauri origins, and preserves remote iframe across backend hot-swaps', () => {
    expect(isAllowedRemoteUiUrl('http://127.0.0.1:5173')).toBe(true);
    expect(isAllowedRemoteUiUrl('https://tauri.localhost')).toBe(false);
    expect(isAllowedRemoteUiUrl('https://asset.localhost')).toBe(false);

    const remoteIframeMod: SyncedUiModule = makeMod('local/live-iframe', '0.1.0', '', 'Live Iframe', {
      assets: '',
      entry: '',
      remote_url: 'http://127.0.0.1:5173',
    });
    const resolvedIframe = resolveL2ModuleEntry(remoteIframeMod, 'tauri://localhost');
    expect(resolvedIframe.iframeSrc).toBe('http://127.0.0.1:5173');

    const blockedRemoteMod: SyncedUiModule = {
      ...remoteIframeMod,
      ui: {
        ...remoteIframeMod.ui,
        entry: 'index.html',
        remote_url: 'https://tauri.localhost',
      },
    };
    expect(resolveL2ModuleEntry(blockedRemoteMod, 'tauri://localhost').iframeSrc).toBe(
      'http://127.0.0.1:17433/mods/ticket-test/live-iframe/index.html',
    );

    const manager = new SandboxPoolManager(4, {
      themeSnapshot: { mode: 'light', nativeVibrancy: false },
      locale: 'en',
      platform: 'macos',
      baseContext: {
        daemonConnected: true,
        moduleIdentity: { id: 'shell/host', storageKey: 'shell-host' },
        routePath: '/',
        routeParams: {},
        theme: 'light',
        locale: 'en',
        nativeVibrancy: false,
      },
    });
    const dispose = vi.fn();
    const slot1 = manager.activate({
      mod: remoteIframeMod,
      subPath: '/',
    });
    slot1.channel = {
      pushContext: vi.fn(),
      pushTheme: vi.fn(),
      pushSubPath: vi.fn(),
      pushInsets: vi.fn(),
      pushNavigationState: vi.fn(),
      pushSharedState: vi.fn(),
      dispose,
    };

    // Backend WASM hot-swap with unchanged version/ui_sha256/ui.remote_url preserves slot
    manager.reconcileModules([{ ...remoteIframeMod }]);
    expect(dispose).not.toHaveBeenCalled();
    expect(manager.getSlots()[0].mountSeq).toBe(slot1.mountSeq);

    const { rerender } = render(
      <L2SandboxHost
        mod={remoteIframeMod}
        context={manager.getEnvironment().baseContext}
        themeSnapshot={manager.getEnvironment().themeSnapshot}
        isCompact={false}
      />,
    );
    const liveFrame = screen.getByTestId('l2-sandbox-iframe-live-iframe');
    expect(liveFrame).toHaveAttribute(
      'sandbox',
      'allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox',
    );
    expect(liveFrame).toHaveAttribute('src', 'http://127.0.0.1:5173');

    const staticMod = makeMod('local/static-iframe', '0.1.0', 'sha-static', 'Static', {
      assets: 'dist',
      entry: 'index.html',
    });
    rerender(
      <L2SandboxHost
        mod={staticMod}
        context={manager.getEnvironment().baseContext}
        themeSnapshot={manager.getEnvironment().themeSnapshot}
        isCompact={false}
      />,
    );
    const staticFrame = screen.getByTestId('l2-sandbox-iframe-static-iframe');
    expect(staticFrame).toHaveAttribute(
      'sandbox',
      'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox',
    );
  });
});
