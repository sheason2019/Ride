import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import type { NavigationStateSnapshot } from '@ride/sdk';
import {
  isAllowedRemoteUiUrl,
  resolveModuleEntryUrl,
  type ModuleView,
  type HostEventFrame,
  type SyncedUiModule,
} from '../state/hostApi';
import { ModuleFrame } from '../components/ModuleFrame';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';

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
    assets_base_url: assetsBaseUrl ?? `http://${key}.localhost:17433`,
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      routes: [
        {
          path: '/main',
          title,
          placement: 'sidebar',
          is_default: id === 'alpha-module/alpha',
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
    centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: initialMods.length,
      url: 'http://127.0.0.1:17433',
      module_sync: {
        phase: 'ready',
        module_count: initialMods.length,
        ui_module_count: initialMods.length,
      },
    }),
    centralSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: initialMods.length,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: initialMods.length, ui_module_count: initialMods.length },
    }),
    centralForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({ id: 'alpha-module/alpha', version: '0.1.0', enabled: true, pending: [] }),
    moduleInstallBytes: vi.fn().mockResolvedValue({ id: 'alpha-module/alpha', version: '0.1.0', enabled: true, pending: [] }),
    moduleSetEnabled: vi.fn().mockResolvedValue({ id: 'alpha-module/alpha', version: '0.1.0', enabled: true, pending: [] }),
    moduleRemove: vi.fn().mockResolvedValue({}),
    modulesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue(initialMods),
    syncModules: vi.fn().mockResolvedValue({
      phase: 'ready',
      module_count: initialMods.length,
      ui_module_count: initialMods.length,
    }),
    subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
      onEventCb(cb);
    }),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
  };
}

describe('UI hot-swap & cache busting', () => {
  it('appends ?v=<ui_sha256> to module entry URL for cache isolation', () => {
    const modV1 = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'Notes',
      {},
      'ride-std-ext-notes--abc123',
      'http://ride-std-ext-notes--abc123.localhost:17433',
    );
    expect(resolveModuleEntryUrl(modV1)).toBe(
      'http://ride-std-ext-notes--abc123.localhost:17433/index.html?v=sha256-v1',
    );
    const modRemote = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'Notes',
      {},
      'ride-std-ext-notes--abc123',
      'https://ride-std-ext-notes--abc123.ride.example.com/',
    );
    expect(resolveModuleEntryUrl(modRemote, 'https://tauri.localhost')).toBe(
      'https://ride-std-ext-notes--abc123.ride.example.com/index.html?v=sha256-v1',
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
    expect(resolveModuleEntryUrl(modNoBase)).toBe('');
  });

  it('remounts ModuleFrame when ui_sha256 or origin changes while preserving the iframe on metadata-only updates', () => {
    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1', 'Alpha');
    const { rerender } = render(
      <ModuleFrame mod={alphaV1} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    const frameV1 = screen.getByTestId('module-frame-iframe-alpha');
    expect(frameV1).toHaveAttribute('src', 'http://alpha.localhost:17433/index.html?v=sha-a-1');

    // Route title metadata change with same version/sha/origin keeps the exact iframe DOM node.
    const alphaMeta = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1', 'Alpha Renamed');
    rerender(<ModuleFrame mod={alphaMeta} themeSnapshot={{ mode: 'light' }} locale="en" />);
    expect(screen.getByTestId('module-frame-iframe-alpha')).toBe(frameV1);

    // Changing ui_sha256 remounts the iframe with the new cache-busted src.
    const alphaV2 = makeMod('alpha-module/alpha', '0.2.0', 'sha-a-2', 'Alpha v2');
    rerender(<ModuleFrame mod={alphaV2} themeSnapshot={{ mode: 'light' }} locale="en" />);
    const frameV2 = screen.getByTestId('module-frame-iframe-alpha');
    expect(frameV2).not.toBe(frameV1);
    expect(frameV2).toHaveAttribute('src', 'http://alpha.localhost:17433/index.html?v=sha-a-2');

    // Changing assets_base_url origin with identical version and sha also remounts cleanly.
    const alphaOriginB = makeMod(
      'alpha-module/alpha',
      '0.2.0',
      'sha-a-2',
      'Alpha v2',
      {},
      'alpha',
      'http://alpha.localhost:18433',
    );
    rerender(<ModuleFrame mod={alphaOriginB} themeSnapshot={{ mode: 'light' }} locale="en" />);
    const frameOriginB = screen.getByTestId('module-frame-iframe-alpha');
    expect(frameOriginB).not.toBe(frameV2);
    expect(frameOriginB).toHaveAttribute('src', 'http://alpha.localhost:18433/index.html?v=sha-a-2');
  });

  it('keeps workspace alive on modules_updated + runtime sync warning and updates guest navigationState', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;

    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {});
    const betaV1 = makeMod('beta-module/beta', '0.1.0', 'sha-b-1', 'Beta V1', {});
    const bridge = makeBridge([alphaV1, betaV1], (cb) => {
      eventCb = cb;
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-workspace-btn'));

    const alphaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-alpha') as HTMLIFrameElement,
    );
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();

    const { sdk: alphaSdk } = attachModuleFrameGuest(alphaIframe);
    const latestNav: { current: NavigationStateSnapshot | null } = { current: null };
    alphaSdk.navigation.subscribeState?.((s) => {
      latestNav.current = s;
    });
    expect(latestNav.current?.routes.map((r) => r.title)).toContain('Alpha V1');

    // Runtime module_sync error must NOT kick user back to BootScreen
    act(() => {
      eventCb?.({
        type: 'module_sync',
        data: { phase: 'error', message: 'network hiccup' },
      });
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(latestNav.current?.routes.map((r) => r.title)).toContain('Alpha V1');

    // Switch to Beta V1 via SDK navigateApp, then disable alpha via modules_updated
    const betaRoute = latestNav.current!.routes.find((r) => r.title === 'Beta V1')!;
    await act(async () => {
      await alphaSdk.navigation.navigateApp(betaRoute.appPath);
    });
    alphaSdk.dispose?.();
    const betaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-beta') as HTMLIFrameElement,
    );
    const { sdk: betaSdk } = attachModuleFrameGuest(betaIframe);
    const betaNav: { current: NavigationStateSnapshot | null } = { current: null };
    betaSdk.navigation.subscribeState?.((s) => {
      betaNav.current = s;
    });
    expect(betaNav.current?.routes.map((r) => r.title)).toContain('Alpha V1');

    act(() => {
      eventCb?.({
        type: 'modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_modules: ['alpha-module/alpha'],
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
    betaSdk.dispose?.();
  });

  it('guides a newly pending module from toast to approval and pushes pending count to guests', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {});
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    const view = (id: string, extra: Partial<ModuleView> = {}): ModuleView => ({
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
    const calm = view('calm-module', { enabled: true, pending_permissions: [] });
    const oldRisky = view('old-risky');
    const agentRisky = view('agent-risky');
    let modulesNow: ModuleView[] = [oldRisky];
    vi.mocked(bridge.modulesList).mockImplementation(async () => modulesNow);
    const pushModules = (list: ModuleView[]) => {
      modulesNow = list;
      act(() => {
        eventCb?.({ type: 'modules', data: list });
      });
    };

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-workspace-btn'));
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-alpha') as HTMLIFrameElement,
    );
    const { sdk: guestSdk } = attachModuleFrameGuest(alphaIframe);
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    // A module already pending when the shell loaded is the baseline:
    // counted in navigationState, with no toast announcing it as news.
    pushModules([oldRisky]);
    await waitFor(() => {
      expect(navState.current?.pendingModuleCount).toBe(1);
    });
    expect(screen.queryByText(/运行前需要你的批准/)).not.toBeInTheDocument();

    // A module published at runtime announces itself with a Review action,
    // and the pending count pushes to navigationState.
    pushModules([calm, oldRisky, agentRisky]);
    expect(await screen.findByText(/agent-risky 已安装/)).toBeInTheDocument();
    expect(navState.current?.pendingModuleCount).toBe(2);

    await user.click(screen.getByRole('button', { name: '去审批' }));
    guestSdk.dispose?.();
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    const riskyCard = screen.getByTestId('central-module-row-agent-risky');
    await user.click(within(riskyCard).getByRole('button', { name: '审批' }));
    await user.click(screen.getByTestId('module-approve-confirm-btn'));
    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith('agent-risky', true, ['host_fs']);
    });

    // Approval lands: enter workspace again and every pending badge clears.
    const agentMod = makeMod('agent-risky', '0.1.0', 'sha-risky', 'Agent Risky');
    const approvedView = (id: string) =>
      view(id, { enabled: true, pending_permissions: [] });
    modulesNow = [calm, approvedView('old-risky'), approvedView('agent-risky')];
    act(() => {
      eventCb?.({
        type: 'modules',
        data: modulesNow,
      });
      eventCb?.({
        type: 'modules_updated',
        data: {
          generation: 3,
          reason: 'hot_reload',
          changed_modules: ['agent-risky'],
          ui_modules: [alphaV1, agentMod],
        },
      });
    });
    await user.click(screen.getByTestId('central-enter-workspace-btn'));
    const nextAlphaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-alpha') as HTMLIFrameElement,
    );
    const { sdk: nextSdk } = attachModuleFrameGuest(nextAlphaIframe);
    expect(nextSdk.navigation.getState?.()?.pendingModuleCount).toBe(0);
    expect(nextSdk.navigation.getState?.()?.routes.map((r) => r.title)).toContain('Agent Risky');
    nextSdk.dispose?.();

    // A second pending module re-toasts, and Review jumps back to Central Detail.
    pushModules([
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
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('central-module-row-second-risky')).toBeInTheDocument();
  });

  it('toasts the first dangerous publish on an initially empty central', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {});
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    const firstRisky: ModuleView = {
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
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-workspace-btn'));
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-alpha') as HTMLIFrameElement,
    );
    const { sdk: guestSdk } = attachModuleFrameGuest(alphaIframe);
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    expect(navState.current?.pendingModuleCount).toBe(0);
    act(() => {
      eventCb?.({ type: 'modules', data: [firstRisky] });
    });
    expect(await screen.findByText(/first-risky 已安装/)).toBeInTheDocument();
    expect(navState.current?.pendingModuleCount).toBe(1);
    guestSdk.dispose?.();
    await user.click(screen.getByRole('button', { name: '去审批' }));
    await waitFor(() => {
      expect(screen.getByTestId('central-module-row-first-risky')).toBeInTheDocument();
    });
  });

  it('ignores an initial null modules frame before the first real listing', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1', 'Alpha V1', {});
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    vi.mocked(bridge.modulesList).mockResolvedValue(null as never);
    const view = (id: string): ModuleView => ({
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
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-workspace-btn'));
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-alpha') as HTMLIFrameElement,
    );
    const { sdk: guestSdk } = attachModuleFrameGuest(alphaIframe);
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    act(() => {
      eventCb?.({ type: 'modules', data: null });
    });
    act(() => {
      eventCb?.({ type: 'modules', data: [view('old-risky')] });
    });
    await waitFor(() => {
      expect(navState.current?.pendingModuleCount).toBe(1);
    });
    expect(screen.queryByText(/运行前需要你的批准/)).not.toBeInTheDocument();

    act(() => {
      eventCb?.({ type: 'modules', data: [view('old-risky'), view('agent-risky')] });
    });
    expect(await screen.findByText(/agent-risky 已安装/)).toBeInTheDocument();
    guestSdk.dispose?.();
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
    expect(resolveModuleEntryUrl(remoteIframeMod, 'tauri://localhost')).toBe(
      'http://127.0.0.1:5173',
    );

    const blockedRemoteMod: SyncedUiModule = {
      ...remoteIframeMod,
      ui: {
        ...remoteIframeMod.ui,
        entry: 'index.html',
        remote_url: 'https://tauri.localhost',
      },
    };
    expect(resolveModuleEntryUrl(blockedRemoteMod, 'tauri://localhost')).toBe(
      'http://live-iframe.localhost:17433/index.html',
    );

    const { rerender } = render(
      <ModuleFrame mod={remoteIframeMod} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    const liveFrame = screen.getByTestId('module-frame-iframe-live-iframe');
    expect(liveFrame).toHaveAttribute('sandbox');
    expect(liveFrame.getAttribute('sandbox')).toContain('allow-scripts');
    expect(liveFrame.getAttribute('sandbox')).not.toContain('allow-top-navigation');
    expect(liveFrame).toHaveAttribute('src', 'http://127.0.0.1:5173');

    // Backend WASM hot-swap with unchanged version/ui_sha256/ui.remote_url preserves iframe DOM node
    rerender(
      <ModuleFrame mod={{ ...remoteIframeMod }} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    expect(screen.getByTestId('module-frame-iframe-live-iframe')).toBe(liveFrame);

    const staticMod = makeMod('local/static-iframe', '0.1.0', 'sha-static', 'Static', {
      assets: 'dist',
      entry: 'index.html',
    });
    rerender(
      <ModuleFrame mod={staticMod} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    const staticFrame = screen.getByTestId('module-frame-iframe-static-iframe');
    expect(staticFrame).toHaveAttribute('sandbox');
    expect(staticFrame.getAttribute('sandbox')).toContain('allow-scripts');
    expect(staticFrame.getAttribute('sandbox')).not.toContain('allow-top-navigation');
  });
});
