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
  storageKey?: string,
  originUrl?: string,
  hostRole: 'peer' | 'central' = 'peer',
): SyncedUiModule {
  const key = storageKey ?? (id.includes('/') ? id.split('/').pop()! : id);
  return {
    id,
    storage_key: key,
    version,
    ui_sha256: uiSha,
    origin_url: originUrl ?? `http://${key}.localhost:17433`,
    host_role: hostRole,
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
    moduleInstallUrl: vi.fn().mockResolvedValue({ id: 'alpha-module/alpha', version: '0.1.0', enabled: true }),
    moduleInstallBytes: vi.fn().mockResolvedValue({ id: 'alpha-module/alpha', version: '0.1.0', enabled: true }),
    moduleSetEnabled: vi.fn().mockResolvedValue({ id: 'alpha-module/alpha', version: '0.1.0', enabled: true }),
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
      'ride-std-ext-notes--abc123',
      'http://ride-std-ext-notes--abc123.localhost:17433',
    );
    expect(resolveModuleEntryUrl(modV1)).toBe(
      'http://ride-std-ext-notes--abc123.localhost:17433/?v=sha256-v1',
    );
    const modRemote = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'ride-std-ext-notes--abc123',
      'https://ride-std-ext-notes--abc123.ride.example.com/',
    );
    expect(resolveModuleEntryUrl(modRemote, 'https://tauri.localhost')).toBe(
      'https://ride-std-ext-notes--abc123.ride.example.com/?v=sha256-v1',
    );
    const modNoBase = makeMod(
      'ghcr.io/sheason2019/ride-std-ext-notes',
      '0.1.0',
      'sha256-v1',
      'ride-std-ext-notes--abc123',
      '',
    );
    expect(resolveModuleEntryUrl(modNoBase)).toBe('');
    expect(resolveModuleEntryUrl(modV1, undefined, '/miniapp/board?tab=2')).toBe(
      'http://ride-std-ext-notes--abc123.localhost:17433/miniapp/board?tab=2&v=sha256-v1',
    );
    expect(resolveModuleEntryUrl(modV1, undefined, '//evil.example/hijack')).toBe('');
  });

  it('remounts ModuleFrame when ui_sha256 or origin changes while preserving the iframe on metadata-only updates', () => {
    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1');
    const { rerender } = render(
      <ModuleFrame mod={alphaV1} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    const frameV1 = screen.getByTestId('module-frame-iframe-alpha');
    expect(frameV1).toHaveAttribute('src', 'http://alpha.localhost:17433/?v=sha-a-1');

    // Re-rendering with a fresh object carrying the same module identity keeps the exact iframe DOM node.
    const alphaClone = { ...alphaV1 };
    rerender(<ModuleFrame mod={alphaClone} themeSnapshot={{ mode: 'light' }} locale="en" />);
    expect(screen.getByTestId('module-frame-iframe-alpha')).toBe(frameV1);

    // Changing ui_sha256 remounts the iframe with the new cache-busted src.
    const alphaV2 = makeMod('alpha-module/alpha', '0.2.0', 'sha-a-2');
    rerender(<ModuleFrame mod={alphaV2} themeSnapshot={{ mode: 'light' }} locale="en" />);
    const frameV2 = screen.getByTestId('module-frame-iframe-alpha');
    expect(frameV2).not.toBe(frameV1);
    expect(frameV2).toHaveAttribute('src', 'http://alpha.localhost:17433/?v=sha-a-2');

    // Changing origin_url with identical version and sha also remounts cleanly.
    const alphaOriginB = makeMod(
      'alpha-module/alpha',
      '0.2.0',
      'sha-a-2',
      'alpha',
      'http://alpha.localhost:18433',
    );
    rerender(<ModuleFrame mod={alphaOriginB} themeSnapshot={{ mode: 'light' }} locale="en" />);
    const frameOriginB = screen.getByTestId('module-frame-iframe-alpha');
    expect(frameOriginB).not.toBe(frameV2);
    expect(frameOriginB).toHaveAttribute('src', 'http://alpha.localhost:18433/?v=sha-a-2');
  });

  it('keeps workspace alive on modules_updated + runtime sync warning and updates guest navigationState', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;

    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1');
    const betaV1 = makeMod('beta-module/beta', '0.1.0', 'sha-b-1');
    const bridge = makeBridge([alphaV1, betaV1], (cb) => {
      eventCb = cb;
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-alpha'));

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
    expect(latestNav.current?.entries.map((e) => e.moduleId)).toContain('alpha-module/alpha');

    // Runtime module_sync error must NOT kick user back to BootScreen
    act(() => {
      eventCb?.({
        type: 'module_sync',
        data: { phase: 'error', message: 'network hiccup' },
      });
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(latestNav.current?.entries.map((e) => e.moduleId)).toContain('alpha-module/alpha');

    // Switch to Beta V1 via SDK navigateApp, then disable alpha via modules_updated
    const betaEntry = latestNav.current!.entries.find((e) => e.moduleId === 'beta-module/beta')!;
    await act(async () => {
      await alphaSdk.navigation.navigateApp(betaEntry.appPath);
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
    expect(betaNav.current?.entries.map((e) => e.moduleId)).toContain('alpha-module/alpha');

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
      expect(betaNav.current?.entries.map((e) => e.moduleId)).not.toContain('alpha-module/alpha');
    });
    expect(screen.queryByTestId('boot-screen')).not.toBeInTheDocument();
    expect(betaNav.current?.entries.map((e) => e.moduleId)).toContain('beta-module/beta');
    betaSdk.dispose?.();
  });

  it('guides users via permission_guide toast to Module Detail and tracks live runtime approval count', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const alphaV1 = makeMod('alpha-module/alpha', '0.1.0', 'sha-a-1');
    const bridge = makeBridge([alphaV1], (cb) => {
      eventCb = cb;
    });
    const riskyModule: ModuleView = {
      id: 'agent-risky',
      storage_key: 'agent-risky',
      version: '0.1.0',
      enabled: true,
      required_permissions: [
        {
          permission: 'kernel/host/fs',
          provider: 'host/kernel',
          description: 'Read and write host filesystem',
          default_permission: 'approve',
        },
      ],
      essential: false,
      order: 0,
      source: null,
      installed_at: '',
      last_error: null,
    };
    vi.mocked(bridge.modulesList).mockResolvedValue([riskyModule]);

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-alpha'));
    const alphaIframe = await waitFor(() =>
      screen.getByTestId('module-frame-iframe-alpha') as HTMLIFrameElement,
    );
    const { sdk: guestSdk } = attachModuleFrameGuest(alphaIframe);
    const navState: { current: NavigationStateSnapshot | null } = { current: null };
    guestSdk.navigation.subscribeState?.((s) => {
      navState.current = s;
    });

    expect(navState.current?.pendingModuleCount).toBe(0);

    // Live runtime approval prompts drive pendingModuleCount in guest navigationState.
    act(() => {
      eventCb?.({
        type: 'pending_permissions',
        data: [
          {
            request_id: 'req-1',
            caller: 'agent-risky',
            provider: 'host/kernel',
            permission: 'kernel/host/exec',
            description: 'Run host processes',
            created_at_ms: 1,
            expires_at_ms: 120_000,
          },
        ],
      });
    });
    await waitFor(() => {
      expect(navState.current?.pendingModuleCount).toBe(1);
    });
    act(() => {
      eventCb?.({ type: 'pending_permissions', data: [] });
    });
    await waitFor(() => {
      expect(navState.current?.pendingModuleCount).toBe(0);
    });

    // A permission_guide event from a denied/rejected permission opens the
    // unified permission guidance dialog whose primary action jumps straight
    // to Module Detail.
    act(() => {
      eventCb?.({
        type: 'permission_guide',
        data: {
          caller: 'agent-risky',
          permission: 'kernel/host/fs',
          description: 'Read and write host filesystem',
          settings_route: '/central/modules/agent-risky?permission=kernel%2Fhost%2Ffs',
          created_at_ms: 1_700_000_000_000,
        },
      });
    });

    const guideDialog = await screen.findByTestId('permission-guide-dialog');
    await user.click(within(guideDialog).getByTestId('permission-guide-open-settings'));
    guestSdk.dispose?.();

    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toContain('permission=kernel%2Fhost%2Ffs');
    expect(screen.getByTestId('module-permission-row-kernel/host/fs')).toBeInTheDocument();
  });

  it('blocks internal tauri origins and preserves iframe DOM node across backend hot-swaps', () => {
    expect(isAllowedRemoteUiUrl('http://127.0.0.1:5173')).toBe(true);
    expect(isAllowedRemoteUiUrl('https://tauri.localhost')).toBe(false);
    expect(isAllowedRemoteUiUrl('https://asset.localhost')).toBe(false);

    const liveIframeMod: SyncedUiModule = makeMod(
      'local/live-iframe',
      '0.1.0',
      '',
      'live-iframe',
      'http://live-iframe.localhost:41000',
    );
    expect(resolveModuleEntryUrl(liveIframeMod, 'tauri://localhost')).toBe(
      'http://live-iframe.localhost:41000/',
    );

    const blockedMod: SyncedUiModule = {
      ...liveIframeMod,
      origin_url: 'https://tauri.localhost',
    };
    expect(resolveModuleEntryUrl(blockedMod, 'tauri://localhost')).toBe('');

    const { rerender } = render(
      <ModuleFrame mod={liveIframeMod} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    const liveFrame = screen.getByTestId('module-frame-iframe-live-iframe');
    expect(liveFrame).toHaveAttribute('sandbox');
    expect(liveFrame.getAttribute('sandbox')).toContain('allow-scripts');
    expect(liveFrame.getAttribute('sandbox')).not.toContain('allow-top-navigation');
    expect(liveFrame).toHaveAttribute('src', 'http://live-iframe.localhost:41000/');

    // Backend WASM hot-swap with unchanged version/ui_sha256/origin_url preserves iframe DOM node
    rerender(
      <ModuleFrame mod={{ ...liveIframeMod }} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    expect(screen.getByTestId('module-frame-iframe-live-iframe')).toBe(liveFrame);

    const staticMod = makeMod('local/static-iframe', '0.1.0', 'sha-static');
    rerender(
      <ModuleFrame mod={staticMod} themeSnapshot={{ mode: 'light' }} locale="en" />,
    );
    const staticFrame = screen.getByTestId('module-frame-iframe-static-iframe');
    expect(staticFrame).toHaveAttribute('sandbox');
    expect(staticFrame.getAttribute('sandbox')).toContain('allow-scripts');
    expect(staticFrame.getAttribute('sandbox')).not.toContain('allow-top-navigation');
  });
});
