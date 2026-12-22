import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import { DaemonConnectDialog } from '../components/DaemonConnectDialog';
import { looksLikeOciSpec } from '../state/useBundleManager';
import type { HostBridge } from '../state/hostBridge';
import type { BundleView, HostEventFrame, SyncedUiModule } from '../state/hostTypes';

const sampleRideStdUiModules: SyncedUiModule[] = [
  {
    id: 'ghcr.io/sheason2019/ride-std-chat',
    storage_key: 'ride-std-chat',
    version: '0.1.0',
    provides: ['ghcr.io/sheason2019/ride-api/chat@0.1.0'],
    ui: {
      assets: 'ui/chat',
      entry: 'ui/chat/index.html',
      capabilities: ['context.read', 'rpc:self', 'stream:self'],
      routes: [
        {
          path: '/chat',
          title: 'Chat',
          title_i18n: { zh: '对话', en: 'Chat' },
          placement: 'sidebar',
          icon: 'chat',
          order: 10,
          is_default: true,
        },
      ],
    },
    ui_sha256: 'sha-chat',
    cache_dir: null,
  },
];

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    daemonsLoad: vi.fn().mockResolvedValue({
      daemons: [{ url: 'https://daemon.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
      current: '',
      token: '',
    }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: false,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'connecting' },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'https://daemon.example',
      bundle_sync: { phase: 'ready', module_count: 2, ui_module_count: 2 },
    }),
    daemonReconnect: vi.fn().mockResolvedValue(undefined),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({
      id: 'ride-std',
      version: '0.1.0',
      enabled: false,
      pending: ['host_fs', 'host_exec'],
    }),
    bundleInstallBytes: vi.fn().mockResolvedValue({
      id: 'local-std',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleUpgrade: vi.fn().mockResolvedValue({
      id: 'ride-std',
      version: '0.2.0',
      enabled: true,
      pending: [],
    }),
    bundleSetEnabled: vi.fn().mockResolvedValue({
      id: 'ride-std',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleRemove: vi.fn().mockResolvedValue({}),
    bundlesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

describe('Two-tier Daemon management & workspace shell (Sparse Two-View Drill-Down)', () => {
  it('opens centered Daemon list by default, adjusts theme/locale via bottom-right settings icon, drills into detail and back, and enters Tier-2 workspace', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const daemonState = {
      daemons: [{ url: 'https://daemon.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
      current: '',
      token: '',
    };
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'system', locale: 'system' }),
      daemonsLoad: vi.fn().mockImplementation(async () => ({ ...daemonState })),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      uiModulesList: vi.fn().mockImplementation(async () =>
        daemonState.current ? sampleRideStdUiModules : [],
      ),
      daemonSwitch: vi.fn().mockImplementation(async (targetUrl: string) => {
        daemonState.current = targetUrl;
        return {
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: targetUrl || 'http://127.0.0.1:17433',
          bundle_sync: { phase: 'ready', module_count: 14, ui_module_count: 1 },
        };
      }),
    });

    render(<App bridge={bridge} />);

    // Cold start stays on View 1 centered Daemon list even when local daemon is already connection_ready with 0 bundles
    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });

    expect(screen.queryByTestId('daemon-sidebar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-detail-view')).not.toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
        expect(screen.queryByTestId('daemon-connections-card')).not.toBeInTheDocument();
    expect(screen.queryByTestId('settings-bundles-tab')).not.toBeInTheDocument();

    // Tier-1 mounts as an absolute overlay layer, never as an in-flow flex sibling,
    // so Tier-2's bottom navigation bar cannot squeeze this layer mid-transition
    const tier1Layer = screen.getByTestId('daemon-screen').parentElement!;
    expect(tier1Layer.className).toContain('absolute');
    expect(tier1Layer.className).toContain('inset-0');
    expect(tier1Layer.className).not.toContain('flex-1');

    // The drill's sideways slide must stay inside the scrollport: with overflow-x
    // left at its computed auto, the slide's rightward overflow grows a classic
    // horizontal scrollbar mid-transition, shrinking clientHeight by 6px and
    // snapping the centered rows (and the bottom action row) up, then back down
    const daemonMain = screen.getByTestId('daemon-screen').querySelector('main');
    expect(daemonMain?.className).toContain('overflow-x-hidden');
    expect(daemonMain?.className).toContain('overflow-y-auto');

    // Zero duplicate top-right dropdown labels visible up front
    expect(screen.queryAllByText('跟随系统')).toHaveLength(0);
    expect(screen.queryAllByText('System')).toHaveLength(0);

    // Lists local and remote daemons + add server as first row inside glass card + centered title without Ride icon
    const listView = screen.getByTestId('daemon-list-view');
    // The drill's sideways slide is clipped by a dedicated viewport
    // wrapper inside the scroller: measured on device, the x-translate
    // expanded the scroller's scrollable overflow region by 16px
    // mid-drill (12px on the way back) before the wrapper existed.
    expect(listView.parentElement?.className).toContain('overflow-x-clip');
    // The clip wrapper grows with overflowing content (min-h-full flex
    // column, sections flex-1) so <main>'s bottom inset/keyboard
    // padding always lands after the last row: a fixed h-full wrapper
    // would strand bottom rows behind the keyboard.
    expect(listView.parentElement?.className).toContain('min-h-full');
    expect(listView.parentElement?.className).toContain('flex-col');
    expect(listView.className).toContain('flex-1');
    expect(listView.querySelector('img')).toBeNull();
    expect(listView.className).toContain('grid');
    expect(listView.className).toContain('grid-rows-[1fr_auto_1fr]');
    expect(listView.className).toContain('flex-1');
    // List shares the detail view's vertical padding so the centered card never jumps on drill-down
    expect(listView.className).toContain('pt-12');
    expect(listView.className).toContain('pb-20');
    expect(listView.className).toContain('sm:pt-14');
    expect(listView.className).not.toContain('py-12');

    const listTitle = screen.getByTestId('daemon-list-title');
    await waitFor(() => {
      expect(listTitle).toHaveTextContent('Select Server');
    });
    expect(listTitle.className).toContain('text-center');

    const serverCard = screen.getByTestId('daemon-server-card');
    expect(serverCard.className).toContain('glass-pane-card');

    // Symmetric 3-row centering structure: title row (justify-end), card row (auto), bottom counterweight row (justify-start)
    expect(listView.children).toHaveLength(3);
    expect(listView.children[0].contains(listTitle)).toBe(true);
    expect(listView.children[0].className).toContain('justify-end');
    expect(listView.children[1]).toBe(serverCard);
    expect(listView.children[2].className).toContain('justify-start');

    const addBtn = screen.getByTestId('daemon-add-connection-btn');
    expect(addBtn).toHaveTextContent('Add Server');
    expect(serverCard.firstElementChild?.contains(addBtn)).toBe(true);

    expect(screen.getByTestId('daemon-item-__local__')).toBeInTheDocument();
    const remoteBtn = screen.getByTestId('daemon-item-https://daemon.example');
    expect(remoteBtn).toBeInTheDocument();

    // Deletable row places ChevronRight before collapsible trash wrapper (0-width by default, expands on hover/focus-within)
    const remoteRow = remoteBtn.parentElement!;
    const trashWrap = screen.getByTestId('daemon-item-trash-wrap-https://daemon.example');
    expect(remoteRow.children[0]).toBe(remoteBtn);
    expect(remoteRow.children[1]).toBe(trashWrap);
    expect(remoteBtn.querySelector('svg')).not.toBeNull();
    expect(trashWrap.className).toContain('w-0');
    expect(trashWrap.className).toContain('ml-0');
    expect(trashWrap.className).toContain('opacity-0');
    expect(trashWrap.className).toContain('pointer-events-none');
    expect(trashWrap.className).toContain('overflow-hidden');
    expect(trashWrap.className).toContain('group-hover:w-8');
    expect(trashWrap.className).toContain('group-hover:ml-1.5');
    expect(trashWrap.className).toContain('group-hover:opacity-100');
    expect(trashWrap.className).toContain('group-focus-within:w-8');
    expect(trashWrap.className).toContain('group-focus-within:opacity-100');

    const settingsBtn = screen.getByTestId('daemon-settings-btn');
    expect(settingsBtn).toHaveTextContent('');

    // Clicking bottom-right settings icon opens theme & locale controls
    await user.click(settingsBtn);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-settings-popover')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('settings-theme-dark'));
    expect(bridge.statePatch).toHaveBeenCalledWith({ theme: 'dark' }, undefined);
    await user.click(screen.getByTestId('settings-locale-zh'));
    expect(bridge.statePatch).toHaveBeenCalledWith({ locale: 'zh' }, undefined);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-title')).toHaveTextContent('选择服务器');
      expect(screen.getByTestId('daemon-add-connection-btn')).toHaveTextContent('添加服务器');
    });
    await user.click(screen.getByTestId('settings-locale-en'));
    expect(bridge.statePatch).toHaveBeenCalledWith({ locale: 'en' }, undefined);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-title')).toHaveTextContent('Select Server');
      expect(screen.getByTestId('daemon-add-connection-btn')).toHaveTextContent('Add Server');
    });

    // Close settings popover
    await user.keyboard('{Escape}');

    // Clicking local daemon (connected, no bundles yet) transitions cleanly into View 2 without Daemon-level warning pane
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-header')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-extensions-card')).toBeInTheDocument();
    });

    // Daemon heading sits directly on the translucent canvas (no identity card wrapper, no top back button)
    expect(screen.queryByTestId('daemon-identity-card')).not.toBeInTheDocument();
    const daemonHeader = screen.getByTestId('daemon-header');
    expect(daemonHeader.className).not.toMatch(/glass-pane|glass-mosaic|shadow-/);
    expect(screen.queryByTestId('daemon-status-banner')).not.toBeInTheDocument();
    expect(daemonHeader).not.toHaveTextContent('Setup needed');
    expect(screen.queryByRole('button', { name: 'Reconnect' })).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-connect-btn')).not.toBeInTheDocument();

    // Extensions header + refresh + install action live inside the unified extensions glass card
    const extensionsCard = screen.getByTestId('daemon-extensions-card');
    expect(extensionsCard.className).toContain('glass-pane-card');
    expect(extensionsCard.contains(screen.getByTestId('daemon-extensions-header'))).toBe(true);
    expect(extensionsCard.contains(screen.getByTestId('daemon-bundles-refresh-btn'))).toBe(true);
    expect(extensionsCard.contains(screen.getByTestId('daemon-install-toggle-btn'))).toBe(true);
    expect(extensionsCard).toHaveTextContent('No modules are installed yet.');

    // Symmetric 3-row vertical centering around the extensions glass card + unified header (Back | Title+truncate endpoint | Enter server)
    const detailView = screen.getByTestId('daemon-detail-view');
    expect(detailView.className).toContain('grid');
    expect(detailView.className).toContain('grid-rows-[1fr_auto_1fr]');
    expect(detailView.className).toContain('flex-1');
    // Same vertical padding as the list view (pb-20 clears the fixed bottom-right settings button)
    expect(detailView.className).toContain('pt-12');
    expect(detailView.className).toContain('pb-20');
    expect(detailView.className).toContain('sm:pt-14');
    expect(detailView.children).toHaveLength(3);
    expect(detailView.children[0].contains(daemonHeader)).toBe(true);
    expect(detailView.children[0].className).toContain('justify-end');
    expect(detailView.children[1]).toBe(extensionsCard);
    expect(screen.queryByTestId('daemon-detail-actions')).not.toBeInTheDocument();

    const backBtn = screen.getByTestId('daemon-back-btn');
    const enterServerBtn = screen.getByTestId('daemon-enter-workspace-btn');
    const endpointMeta = screen.getByTestId('daemon-endpoint-meta');
    expect(daemonHeader.className).toContain('flex');
    expect(daemonHeader.className).toContain('items-center');
    expect(daemonHeader.children[0]).toBe(backBtn);
    expect(daemonHeader.children[1].contains(endpointMeta)).toBe(true);
    expect(endpointMeta.className).toContain('truncate');
    expect(daemonHeader.children[2].contains(enterServerBtn)).toBe(true);
    expect(backBtn).toHaveTextContent('');
    expect(backBtn).toHaveAccessibleName('Back');
    expect(backBtn.querySelector('svg')).not.toBeNull();
    expect(enterServerBtn).toHaveTextContent('Enter server');
    expect(enterServerBtn.querySelector('svg')).not.toBeNull();
    expect(enterServerBtn).toBeDisabled();
    expect(enterServerBtn).toHaveAttribute(
      'title',
      'This server has no available routes. Install a module first.',
    );

    // popLayout drill: the detail view mounts immediately while the list
    // cross-fades out of flow, so absence assertions wait for the fade.
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-list-view')).not.toBeInTheDocument();
    });
    expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-bundle-install-input')).not.toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // Clicking Back returns to View 1 centered Daemon list before entering workspace
    await user.click(backBtn);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
      expect(screen.queryByTestId('daemon-detail-view')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeDisabled();
    });

    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    // Clicking a remote daemon connects and transitions into View 2, hiding healthy status strip and showing Enter server CTA without Reconnect
    await user.click(screen.getByTestId('daemon-item-https://daemon.example'));
    expect(bridge.daemonSwitch).toHaveBeenCalledWith('https://daemon.example', null);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-header')).toHaveTextContent('daemon.example');
      expect(screen.getByTestId('daemon-header')).not.toHaveTextContent('Ready');
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent(
        /进入服务器|Enter server/,
      );
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
      expect(screen.queryByRole('button', { name: 'Reconnect' })).not.toBeInTheDocument();
      expect(screen.queryByTestId('daemon-status-banner')).not.toBeInTheDocument();
    });

    // Clicking primary CTA enters Tier-2 workspace under LazyMotion strict and mounts L2 iframe.
    // The sync crossfade mounts Tier-2 immediately while Tier-1 exit finishes, so both tiers
    // briefly coexist; wait for the entering side and the exiting side separately.
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-ride-std-chat')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    });

    // Tier-2 mounts as the same absolute overlay layer, never as an in-flow flex sibling
    const tier2Layer = screen.getByTestId('host-ready-screen').closest('.inset-0')!;
    expect(tier2Layer.className).toContain('absolute');
    expect(tier2Layer.className).not.toContain('flex-1');
  });

  it('hides package permissions & provided interfaces by default and reveals them on row click in Daemon Detail', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const providedInterfaces = [
      'ghcr.io/sheason2019/ride-api/workspace@0.1.0',
      'ghcr.io/sheason2019/ride-api/instructions@0.1.0',
    ];
    const sampleBundles: BundleView[] = [
      {
        id: 'ride-std',
        storage_key: 'ride-std',
        version: '0.4.2',
        enabled: true,
        provides: providedInterfaces,
        approved_permissions: ['host_fs', 'host_exec'],
        pending_permissions: [],
        has_wasm: true,
        has_assets: false,
        essential: true,
        order: 0,
        source: 'builtin',
        installed_at: '2026-12-08T00:00:00Z',
        last_error: null,
      },
    ];
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      }),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
      bundlesList: vi.fn().mockResolvedValue(sampleBundles),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();

    // Drill into local daemon detail
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-bundle-row-ride-std')).toBeInTheDocument();
    });

    // Healthy state: status banner hidden; details live inside the Module Detail drill-down
    expect(screen.queryByTestId('daemon-status-banner')).not.toBeInTheDocument();
    const bundleRow = screen.getByTestId('daemon-bundle-row-ride-std');
    const toggleBtn = screen.getByTestId('daemon-bundle-toggle-ride-std');
    const rowHeader = toggleBtn.parentElement!;
    expect(bundleRow).toHaveTextContent('0.4.2');
    expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
    expect(screen.queryByText(/ride-api\/instructions/)).not.toBeInTheDocument();

    // Seamless full-row press feedback (scale only, constant bg) + ::after stretched hit overlay + pointer-events-none actions wrapper
    expect(rowHeader.className).toContain('relative');
    expect(rowHeader.className).toContain('ride-pressable-row');
    expect(rowHeader.className).not.toContain('hover:bg-foreground/[0.03]');
    expect(toggleBtn.className).toContain('after:absolute');
    expect(toggleBtn.className).toContain('after:inset-0');
    expect(toggleBtn.className).toContain("after:content-['']");
    expect(toggleBtn.className).toContain('cursor-pointer');
    expect(toggleBtn.className).toContain('text-left');
    const disableBtn = within(bundleRow).getByRole('button', { name: '停用' });
    const actionsWrapper = disableBtn.parentElement!;
    expect(toggleBtn.contains(disableBtn)).toBe(false);
    expect(actionsWrapper.className).toContain('pointer-events-none');
    expect(actionsWrapper.className).toContain('relative');
    expect(actionsWrapper.className).toContain('z-10');
    expect(disableBtn.className).toContain('pointer-events-auto');

    // Clicking the row drills into Module Detail with unified header, deps tree, permissions, and provides
    await user.click(toggleBtn);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });
    const moduleView = screen.getByTestId('module-detail-view');
    const moduleHeader = within(moduleView).getByTestId('module-detail-header');
    expect(moduleHeader.className).toContain('items-center');
    expect(moduleHeader.children[0]).toBe(within(moduleView).getByTestId('module-detail-back-btn'));
    expect(within(moduleView).getByTestId('module-detail-meta').className).toContain('truncate');
    expect(within(moduleView).getByTestId('module-deps-tree')).toBeInTheDocument();

    const permsList = within(moduleView).getByTestId('bundle-permissions-list');
    expect(permsList.tagName).toBe('UL');
    expect(permsList.className).toContain('list-disc');
    const permItems = within(permsList).getAllByRole('listitem');
    expect(permItems.map((li) => li.textContent)).toEqual([
      '读写宿主机文件系统（以 /host 暴露的真实根目录）',
      '运行宿主机进程（bash、stdio）',
    ]);

    const providesList = within(moduleView).getByTestId('bundle-provides-list');
    const provideItems = within(providesList).getAllByRole('listitem');
    expect(provideItems).toHaveLength(2);
    expect(provideItems.map((li) => li.textContent).join(' ')).toContain(
      'ghcr.io/sheason2019/ride-api/instructions@0.1.0',
    );

    // Clicking Back returns to Daemon Detail cleanly
    await user.click(within(moduleView).getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
    });
  });

  it('shows the clean daemon version without git hash or client version on local detail when versions match', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      bundleVersion: vi.fn().mockResolvedValue({
        client: { version: '0.1.1', git_sha: 'cafe0101dead' },
        daemon: { version: '0.1.1-debug', git_sha: 'beef0202beef' },
      }),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-header')).toHaveTextContent('Daemon 版本 0.1.1');
    });

    const header = screen.getByTestId('daemon-header');
    expect(header).toHaveTextContent('本机');
    expect(header).not.toHaveTextContent('cafe0101');
    expect(header).not.toHaveTextContent('beef0202');
    expect(header).not.toHaveTextContent('0.1.1-debug');
    expect(header).not.toHaveTextContent('client');
    expect(header).not.toHaveTextContent('客户端');
    expect(screen.queryByTestId('daemon-version-mismatch')).not.toBeInTheDocument();
  });

  it('refetches the daemon version on switch and warns only when the remote daemon version mismatches the client', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let daemonInfo: { version: string; git_sha: string } = {
      version: '0.1.1',
      git_sha: 'cafe0101dead',
    };
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({
        daemons: [{ url: 'https://daemon.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
        current: '',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      daemonSwitch: vi.fn().mockImplementation(async (targetUrl: string) => {
        daemonInfo = targetUrl
          ? { version: '0.1.0', git_sha: 'beef0202beef' }
          : { version: '0.1.1', git_sha: 'cafe0101dead' };
        return {
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: targetUrl || 'http://127.0.0.1:17433',
          bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        };
      }),
      bundleVersion: vi.fn().mockImplementation(async () => ({
        client: { version: '0.1.1', git_sha: 'cafe0101dead' },
        daemon: daemonInfo,
      })),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-header')).toHaveTextContent('Daemon 版本 0.1.1');
    });
    expect(screen.queryByTestId('daemon-version-mismatch')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('daemon-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-item-https://daemon.example'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-header')).toHaveTextContent('Daemon 版本 0.1.0');
      expect(screen.getByTestId('daemon-version-mismatch')).toBeInTheDocument();
    });

    const header = screen.getByTestId('daemon-header');
    expect(header).not.toHaveTextContent('cafe0101');
    expect(header).not.toHaveTextContent('beef0202');
    expect(screen.getByTestId('daemon-version-mismatch')).toHaveTextContent('版本不匹配');
    expect(screen.getByTestId('daemon-version-mismatch')).toHaveTextContent('0.1.0');
    expect(screen.getByTestId('daemon-version-mismatch')).toHaveTextContent('0.1.1');
  });

  it('stays on standalone Daemon management page when initial daemon boot fails and recovers on Retry in Detail view', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bootStatus = vi.fn().mockResolvedValue({
      ready: false,
      connection_ready: false,
      ui_module_count: 0,
      url: '',
      bundle_sync: { phase: 'error', message: 'connection refused' },
      error: { code: 'transport', message: 'connection refused' },
    });
    const bootRetry = vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    });
    const bridge = makeBridge({
      bootStatus,
      bootRetry,
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    expect(bootStatus).toHaveBeenCalledWith();
    expect(bootRetry).not.toHaveBeenCalled();
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-sidebar')).not.toBeInTheDocument();

    // Drill into local daemon detail to inspect disconnection and disabled Enter server + retry
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.getByText('Not connected to a daemon')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent('Enter server');
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeDisabled();
      expect(screen.getByTestId('daemon-status-banner').className).toContain('glass-mosaic-rose');
    });
    expect(screen.queryByTestId('daemon-identity-card')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Reconnect' })).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'retry' }));
    await waitFor(() => {
      expect(bootRetry).toHaveBeenCalledTimes(1);
      expect(screen.queryByTestId('daemon-status-banner')).not.toBeInTheDocument();
      expect(screen.getByText('No modules are installed yet.')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
  });

  it('opens install dialog from header action, installs ride-std, approves permissions, and enters Tier-2 L2 Chat iframe', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    let enabled = false;
    const bridge = makeBridge({
      bundleSetEnabled: vi.fn().mockImplementation(async () => {
        enabled = true;
        return {
          id: 'ride-std',
          version: '0.1.0',
          enabled: true,
          pending: [],
        };
      }),
      uiModulesList: vi.fn().mockImplementation(async () =>
        enabled ? sampleRideStdUiModules : [],
      ),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    // Drill into local daemon detail
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });

    // Install dialog stays closed by default; no inline install form on the detail page
    expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-bundle-install-input')).not.toBeInTheDocument();

    // Header action opens the install dialog with the full form
    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-bundle-install-dialog')).toBeInTheDocument();
    });

    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ride-org/ride-std');
    await user.click(screen.getByTestId('bundle-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByText('Approve ride-std')).toBeInTheDocument();
      expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    });
    await user.click(screen.getByRole('button', { name: 'Approve and enable' }));
    expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('ride-std', true, [
      'host_fs',
      'host_exec',
    ]);

    act(() => {
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 1 },
      });
      eventCb!({
        type: 'ui_modules',
        data: sampleRideStdUiModules,
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent('Enter server');
    });

    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-ride-std-chat')).toBeInTheDocument();
    });
  });

  it('pre-inspects OCI spec permissions before pulling layers', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge({
      bundleInspectRemote: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        protocol: '0.1.2',
        reference: 'ghcr.io/ride/oci-demo:protocol-0.1.2',
        digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        config_digest: 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        permissions: ['host_fs', 'host_exec'],
        provides: ['ghcr.io/ride/demo-api@0.1.0'],
        total_layer_bytes: 1024,
        missing_layer_bytes: 512,
        layer_count: 2,
        missing_layer_count: 1,
        signed: false,
      }),
      bundleInstallUrl: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        enabled: true,
        pending: [],
      }),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ghcr.io/ride/oci-demo');
    await user.click(screen.getByTestId('bundle-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    });
    expect(bridge.bundleInspectRemote).toHaveBeenCalledWith('ghcr.io/ride/oci-demo');
    expect(bridge.bundleInstallUrl).not.toHaveBeenCalled();

    await user.click(screen.getByRole('button', { name: 'Approve and enable' }));
    await waitFor(() => {
      expect(bridge.bundleInstallUrl).toHaveBeenCalledWith('ghcr.io/ride/oci-demo', [
        'host_fs',
        'host_exec',
      ]);
    });
  });

  it('shows the real backend error inside the approval dialog on failure', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge({
      bundleInspectRemote: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        protocol: '0.1.2',
        reference: 'ghcr.io/ride/oci-demo:protocol-0.1.2',
        digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        config_digest: 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        permissions: ['host_fs'],
        provides: [],
        total_layer_bytes: 1024,
        missing_layer_bytes: 512,
        layer_count: 2,
        missing_layer_count: 1,
        signed: false,
      }),
      bundleInstallUrl: vi.fn().mockRejectedValue({
        code: 'refused',
        message: 'module `oci-demo` init failed: Operation not permitted (os error 63)',
        status: null,
        detail: null,
      }),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ghcr.io/ride/oci-demo');
    await user.click(screen.getByTestId('bundle-install-url-btn'));
    await waitFor(() => {
      expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('bundle-approve-confirm-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('bundle-approval-error')).toHaveTextContent(
        'module `oci-demo` init failed: Operation not permitted (os error 63)',
      );
    });
    expect(screen.queryByText('[object Object]')).not.toBeInTheDocument();
    expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    expect(screen.getByTestId('bundle-approve-confirm-btn')).not.toBeDisabled();
    expect(bridge.bundleInstallUrl).toHaveBeenCalledWith('ghcr.io/ride/oci-demo', ['host_fs']);
  });

  it('disables approve and cancel while the approval install is in flight', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let resolveInstall: (value: unknown) => void = () => {};
    const bundleInstallUrl = vi.fn().mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveInstall = resolve;
        }),
    );
    const bridge = makeBridge({
      bundleInspectRemote: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        protocol: '0.1.2',
        reference: 'ghcr.io/ride/oci-demo:protocol-0.1.2',
        digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        config_digest: 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        permissions: ['host_fs'],
        provides: [],
        total_layer_bytes: 1024,
        missing_layer_bytes: 512,
        layer_count: 2,
        missing_layer_count: 1,
        signed: false,
      }),
      bundleInstallUrl,
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ghcr.io/ride/oci-demo');
    await user.click(screen.getByTestId('bundle-install-url-btn'));
    await waitFor(() => {
      expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    });

    const confirm = screen.getByTestId('bundle-approve-confirm-btn');
    await user.click(confirm);
    await waitFor(() => {
      expect(confirm).toBeDisabled();
    });
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
    const approveRing = confirm.querySelector('[role="progressbar"]')!;
    expect(approveRing.getAttribute('class')?.split(/\s+/)).toContain('ride-spinner');
    expect(approveRing.getAttribute('class')?.split(/\s+/)).not.toContain('text-primary');
    expect(approveRing.querySelector('path')?.getAttribute('stroke')).toBe('currentColor');

    await user.click(confirm);
    expect(bundleInstallUrl).toHaveBeenCalledTimes(1);

    resolveInstall({ id: 'ghcr.io/ride/oci-demo', version: '0.2.0', enabled: true, pending: [] });
    await waitFor(() => {
      expect(screen.queryByTestId('bundle-approve-confirm-btn')).not.toBeInTheDocument();
    });
    expect(bundleInstallUrl).toHaveBeenCalledWith('ghcr.io/ride/oci-demo', ['host_fs']);
  });

  it('keeps the bundle install dialog closed by default and shows the full form on demand', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    render(<App bridge={makeBridge()} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
    });

    expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-bundle-install-input')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-bundle-install-dialog')).toBeInTheDocument();
    });
    expect(screen.getByTestId('daemon-bundle-install-input')).toBeInTheDocument();
    expect(screen.getByTestId('daemon-bundle-install-archive-btn')).toBeInTheDocument();
    expect(screen.getByTestId('daemon-bundle-install-cancel-btn')).toBeInTheDocument();
    expect(screen.getByTestId('bundle-install-url-btn')).toBeDisabled();

    await user.click(screen.getByTestId('daemon-bundle-install-cancel-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    });
  });

  it('keeps the install dialog open with the error and typed spec on failure, then closes on success', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bundleInstallUrl = vi
      .fn()
      .mockRejectedValueOnce(new Error('install boom'))
      .mockResolvedValue({ id: 'demo', version: '0.1.0', enabled: true, pending: [] });
    render(<App bridge={makeBridge({ bundleInstallUrl })} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'org/demo');
    await user.click(screen.getByTestId('bundle-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('daemon-bundle-install-dialog')).toHaveTextContent(
        'install boom',
      );
    });
    expect(screen.getByTestId('daemon-bundle-install-input')).toHaveValue('org/demo');
    expect(screen.getByTestId('bundle-install-url-btn')).not.toBeDisabled();

    await user.click(screen.getByTestId('bundle-install-url-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    });
    expect(bundleInstallUrl).toHaveBeenCalledTimes(2);
    expect(bundleInstallUrl).toHaveBeenCalledWith('org/demo', []);
  });

  it('disables install submit and cancel while installation is in flight', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let resolveInstall: (value: unknown) => void = () => {};
    const bundleInstallUrl = vi.fn().mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveInstall = resolve;
        }),
    );
    render(<App bridge={makeBridge({ bundleInstallUrl })} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'org/demo');
    await user.click(screen.getByTestId('bundle-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('bundle-install-url-btn')).toBeDisabled();
    });
    expect(screen.getByTestId('daemon-bundle-install-cancel-btn')).toBeDisabled();
    expect(screen.getByTestId('daemon-bundle-install-input')).toBeDisabled();
    const installRing = screen
      .getByTestId('bundle-install-url-btn')
      .querySelector('[role="progressbar"]')!;
    expect(installRing.getAttribute('class')?.split(/\s+/)).toContain('ride-spinner');
    expect(installRing.getAttribute('class')?.split(/\s+/)).not.toContain('text-primary');
    expect(installRing.querySelector('path')?.getAttribute('stroke')).toBe('currentColor');

    resolveInstall({ id: 'demo', version: '0.1.0', enabled: true, pending: [] });
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-bundle-install-dialog')).not.toBeInTheDocument();
    });
  });

  it('stays on Tier-1 Daemon page on Ready/Connected events, enters Tier-2 only on explicit click, stays on Tier-1 when returning, and returns to the Daemon detail page when ui_modules become empty', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    act(() => {
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 1 },
      });
      eventCb!({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 10,
          ui_module_count: 1,
        },
      });
      eventCb!({
        type: 'ui_modules',
        data: sampleRideStdUiModules,
      });
    });

    // Initial Ready/Connected events must NOT auto-leave Tier-1 Daemon selection page
    await waitFor(() => {
      expect(screen.getByTestId('daemon-item-__local__')).toHaveTextContent('就绪');
    });
    expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();

    // Explicit drill-down + Enter server enters Tier-2 ResponsiveScaffold
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent('进入服务器');
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-drawer-trigger')).not.toBeInTheDocument();
      expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    });

    const win = window as unknown as { __rideHandleBack?: () => boolean };
    act(() => {
      expect(win.__rideHandleBack!()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });

    // Background reconnect / Ready / Connected events must keep user on Tier-1 once they returned
    act(() => {
      eventCb!({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 10,
          ui_module_count: 1,
        },
      });
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 1 },
      });
    });
    expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent('进入服务器');
    });

    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    });

    act(() => {
      eventCb!({ type: 'ui_modules', data: [] });
    });
    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('not-found-home-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    act(() => {
      eventCb!({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });

    // Reconnecting in background after disconnect stays on Tier-1 Daemon page until user explicitly enters
    act(() => {
      eventCb!({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 10,
          ui_module_count: 0,
        },
      });
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 0 },
      });
    });
    expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
  });

  it('switches to a connecting remote daemon, waits for Ready/Connected on Tier-1 Detail view, and enters Tier-2 smoothly on click', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({
        daemons: [{ url: 'https://remote.example', token: 'tok', last_used: '2026-12-09T00:00:00Z' }],
        current: '',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      daemonSwitch: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'https://remote.example',
        bundle_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-item-https://remote.example'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-status-banner')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeDisabled();
    });

    act(() => {
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
      eventCb!({
        type: 'connection_state',
        data: {
          phase: 'connected',
          module_count: 1,
          ui_module_count: 1,
        },
      });
      eventCb!({
        type: 'ui_modules',
        data: sampleRideStdUiModules,
      });
    });

    // Remains on Detail view with Enter server enabled; does not auto-jump before explicit click
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
      expect(screen.queryByTestId('daemon-status-banner')).not.toBeInTheDocument();
    });
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-ride-std-chat')).toBeInTheDocument();
    });
  });

  it('keeps extension row compact with interactive Incompatible button and opens Stained Glass Dialog for details, retry, and upgrade', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    const motionCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/motion.css'),
      'utf8',
    );
    const styleEl = document.createElement('style');
    styleEl.textContent = `${glassCss}\n${motionCss}`;
    document.head.appendChild(styleEl);

    try {
      const syncBundles = vi
        .fn()
        .mockRejectedValueOnce({ code: 'api', message: 'client bundle ABI mismatch (retry)' });
      const bridge = makeBridge({
        stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
        daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
        bootStatus: vi.fn().mockResolvedValue({
          ready: true,
          connection_ready: false,
          ui_module_count: 0,
          url: 'http://127.0.0.1:17433',
          bundle_sync: {
            phase: 'error',
            message: 'client bundle ABI mismatch: host expects 0.1.0',
          },
        }),
        bundlesList: vi.fn().mockResolvedValue([
          {
            id: 'ride-std',
            storage_key: 'ride-std',
            version: '0.0.9',
            enabled: true,
            provides: ['ghcr.io/sheason2019/ride-api/client@0.1.0'],
            has_wasm: true,
            essential: true,
            order: 0,
            source: 'builtin',
            installed_at: '2026-12-07T00:00:00Z',
            last_error: null,
          },
        ]),
        syncBundles,
      });

      const { container } = render(<App bridge={bridge} />);

      await waitFor(() => {
        expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
      });

      // Active row displays status indicator before drilling in
      expect(screen.getByTestId('daemon-item-__local__')).toHaveTextContent('需要更新');

      // Drill into Detail view: daemon heading sits directly on background, extension card stays compact
      await user.click(screen.getByTestId('daemon-item-__local__'));
      await waitFor(() => {
        expect(screen.getByTestId('bundle-incompatible-btn-ride-std')).toBeInTheDocument();
      });

      expect(screen.queryByTestId('daemon-identity-card')).not.toBeInTheDocument();
      expect(screen.queryByRole('button', { name: '重新连接' })).not.toBeInTheDocument();
      expect(screen.queryByTestId('daemon-connect-btn')).not.toBeInTheDocument();
      expect(screen.queryByTestId('daemon-status-banner')).not.toBeInTheDocument();
      expect(screen.queryByTestId('bundle-incompatible-banner-ride-std')).not.toBeInTheDocument();
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

      const headerEl = screen.getByTestId('daemon-header');
      expect(headerEl.className).not.toMatch(/glass-pane|glass-mosaic|shadow-/);
      expect(headerEl).toHaveTextContent('本机');
      expect(headerEl).not.toHaveTextContent('需要更新');

      const extensionsCard = screen.getByTestId('daemon-extensions-card');
      expect(extensionsCard.className).toContain('glass-pane-card');
      expect(extensionsCard.contains(screen.getByTestId('daemon-extensions-header'))).toBe(true);
      expect(extensionsCard).toHaveTextContent('模块1');

      const rideStdRow = screen.getByTestId('daemon-bundle-row-ride-std');
      expect(extensionsCard.contains(rideStdRow)).toBe(true);
      expect(rideStdRow).toHaveTextContent('不兼容');
      expect(rideStdRow).not.toHaveTextContent('运行中');
      expect(rideStdRow).not.toHaveTextContent('当前 Daemon 上的 ride-std 版本与客户端不兼容');

      const incompatibleBtn = screen.getByTestId('bundle-incompatible-btn-ride-std');
      const incompatibleDisableBtn = within(rideStdRow).getByRole('button', { name: '停用' });
      const actionsWrapper = incompatibleBtn.parentElement!;
      expect(incompatibleBtn).toHaveAccessibleName('查看 ride-std 不兼容详情');
      expect(incompatibleBtn.className).toContain('ride-pressable');
      expect(incompatibleBtn.className).not.toContain('hover:bg-amber-500/12');
      expect(incompatibleBtn.className).toContain('pointer-events-auto');
      expect(incompatibleDisableBtn.className).toContain('pointer-events-auto');
      expect(actionsWrapper.className).toContain('pointer-events-none');
      expect(actionsWrapper.className).toContain('z-10');
      expect(screen.getByTestId('daemon-bundle-toggle-ride-std').contains(incompatibleBtn)).toBe(false);

      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
            expect(screen.queryByRole('alert')).not.toBeInTheDocument();

      // Clicking the interactive amber Incompatible button opens the Stained Glass Dialog without drilling into Module Detail
      await user.click(incompatibleBtn);
      expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
      const dialog = await screen.findByRole('dialog');
      const dialogSurface = dialog.querySelector('[data-slot="dialog-motion"]') as HTMLElement;
      expect(dialogSurface.className).toContain('glass-pane-elevated');
      expect(dialog).toHaveTextContent('ride-std 版本不兼容');
      expect(dialog).toHaveTextContent('当前 Daemon 上的 ride-std 版本与客户端不兼容');

      // Technical detail is collapsed until "技术详情" toggle is clicked inside the dialog
      expect(screen.queryByTestId('daemon-sync-detail')).not.toBeInTheDocument();
      await user.click(within(dialog).getByTestId('daemon-details-toggle'));
      await waitFor(() => {
        expect(screen.getByTestId('daemon-sync-detail')).toHaveTextContent(
          'client bundle ABI mismatch: host expects 0.1.0',
        );
      });

      // Ambient backdrop remains an isolated empty sibling layer
      const canvas = container.querySelector('.ride-ambient-canvas');
      expect(canvas).not.toBeNull();
      expect(canvas).toHaveAttribute('aria-hidden', 'true');
      expect(canvas?.contains(screen.getByTestId('daemon-screen'))).toBe(false);

      const upgradeBtn = within(dialog).getByTestId('daemon-upgrade-bundle-btn');
      const retrySyncBtn = within(dialog).getByRole('button', { name: '重试同步' });
      const backBtn = screen.getByTestId('daemon-back-btn');
      const settingsBtn = screen.getByTestId('daemon-settings-btn');

      expect(upgradeBtn).toHaveTextContent('升级 ride-std');
      for (const el of [incompatibleBtn, upgradeBtn, retrySyncBtn, backBtn, settingsBtn]) {
        let cur: HTMLElement | null = el;
        while (cur && cur !== document.body) {
          const style = getComputedStyle(cur);
          expect(style.pointerEvents).not.toBe('none');
          expect(style.zIndex).not.toBe('-1');
          cur = cur.parentElement;
        }
      }

      // Retry sync inside the dialog updates detail text cleanly
      await user.click(retrySyncBtn);
      await waitFor(() => {
        expect(syncBundles).toHaveBeenCalledTimes(1);
        expect(screen.getByTestId('daemon-sync-detail')).toHaveTextContent(
          'client bundle ABI mismatch (retry)',
        );
      });

      await user.click(upgradeBtn);
      await waitFor(() => {
        expect(bridge.bundleUpgrade).toHaveBeenCalledWith('ride-std', []);
      });

      // Close dialog cleanly and verify bottom-right settings popover still works
      await user.click(within(dialog).getByRole('button', { name: '关闭' }));
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      });

      await user.click(settingsBtn);
      await waitFor(() => {
        expect(screen.getByTestId('settings-theme-dark')).toBeInTheDocument();
      });
      await user.click(screen.getByTestId('settings-theme-dark'));
      expect(bridge.statePatch).toHaveBeenCalledWith({ theme: 'dark' }, undefined);
      await user.keyboard('{Escape}');

      // Drilling into ride-std module detail still works cleanly without opening the incompatibility dialog
      await user.click(screen.getByTestId('daemon-bundle-toggle-ride-std'));
      await waitFor(() => {
        expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
      });
      expect(screen.getByTestId('module-detail-view')).toHaveTextContent(
        'ghcr.io/sheason2019/ride-api/client@0.1.0',
      );
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    } finally {
      styleEl.remove();
    }
  });

  it('contains zero hardcoded ride-std strings across Daemon UI sources and i18n dictionaries', () => {
    const shellSrc = path.resolve(import.meta.dirname, '..');
    for (const rel of [
      'screens/DaemonScreen.tsx',
      'screens/daemon/DaemonExtensionsSection.tsx',
      'screens/daemon/DaemonStatusStrip.tsx',
      'components/BundleManagement.tsx',
      'components/BundleDialogs.tsx',
      'i18n/en.json',
      'i18n/zh.json',
    ]) {
      const content = fs.readFileSync(path.join(shellSrc, rel), 'utf8');
      expect(content).not.toMatch(/ride-std/i);
    }
  });

  it('uses the same centered list -> detail drill-down natively on mobile (<768px), opens inline Add Server form in card, and deletes custom servers via trash button', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const prevWidth = window.innerWidth;
    window.innerWidth = 390;

    try {
      let daemons = [{ url: 'https://studio-m4.local', token: '', last_used: '2026-12-08T00:00:00Z' }];
      const bridge = makeBridge({
        stateLoad: vi.fn().mockResolvedValue({ theme: 'system', locale: 'zh' }),
        daemonsLoad: vi.fn().mockImplementation(async () => ({
          daemons,
          current: '',
          token: '',
        })),
        daemonForget: vi.fn().mockImplementation(async (targetUrl: string) => {
          daemons = daemons.filter((d) => d.url !== targetUrl);
          return daemons;
        }),
        daemonSwitch: vi.fn().mockImplementation(async (targetUrl: string) => ({
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: targetUrl || 'http://127.0.0.1:17433',
          bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        })),
      });

      render(<App bridge={bridge} />);

      await waitFor(() => {
        expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
      });
      expect(screen.queryByTestId('daemon-sidebar')).not.toBeInTheDocument();
      expect(screen.getByTestId('daemon-item-https://studio-m4.local')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-settings-btn')).toBeInTheDocument();

      // Clicking trash button forgets server without triggering daemonSwitch
      await user.click(screen.getByTestId('daemon-forget-item-https://studio-m4.local'));
      await waitFor(() => {
        expect(bridge.daemonForget).toHaveBeenCalledWith('https://studio-m4.local');
        expect(screen.queryByTestId('daemon-item-https://studio-m4.local')).not.toBeInTheDocument();
      });
      expect(bridge.daemonSwitch).not.toHaveBeenCalled();

      // Clicking first row "添加服务器" reveals inline add-server form inside the server list card
      await user.click(screen.getByTestId('daemon-add-connection-btn'));
      await waitFor(() => {
        expect(screen.getByTestId('daemon-add-form')).toBeInTheDocument();
      });
      expect(screen.getByTestId('daemon-server-card').contains(screen.getByTestId('daemon-add-form'))).toBe(
        true,
      );

      await user.type(screen.getByTestId('daemon-add-url-input'), 'https://mac-mini.local');
      await user.click(screen.getByTestId('daemon-add-submit-btn'));
      await waitFor(() => {
        expect(bridge.daemonSwitch).toHaveBeenCalledWith('https://mac-mini.local', null);
        expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      });
    } finally {
      window.innerWidth = prevWidth;
      act(() => {
        window.dispatchEvent(new Event('resize'));
      });
    }
  });

  it('includes Tauri window drag permissions and restricts data-tauri-drag-region strictly to the top titlebar strip in Tier-1 Daemon list & detail', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const capabilityPath = path.resolve(
      import.meta.dirname,
      '../../../../../capabilities/default.json',
    );
    const capability = JSON.parse(fs.readFileSync(capabilityPath, 'utf8')) as {
      permissions: string[];
    };
    expect(capability.permissions).toContain('core:window:allow-start-dragging');
    expect(capability.permissions).toContain('core:window:allow-toggle-maximize');

    const bridge = makeBridge();
    const { container } = render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    // Tier-1 list view: ONLY the dedicated overlaid h-9 top drag strip has data-tauri-drag-region
    const topStrip = screen.getByTestId('daemon-drag-region');
    expect(topStrip).toHaveAttribute('data-tauri-drag-region');
    expect(topStrip.className).toContain('fixed');
    expect(topStrip.className).toContain('inset-x-0');
    expect(topStrip.className).toContain('top-0');
    expect(topStrip.className).toContain('z-[200]');
    expect(topStrip.className).toContain('h-9');
    expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);

    // Main frame, canvas, list view, and interactive controls MUST NOT have data-tauri-drag-region
    const canvas = container.querySelector('.ride-ambient-canvas');
    expect(canvas).not.toBeNull();
    expect(canvas).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('daemon-screen')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('daemon-list-view')).not.toHaveAttribute('data-tauri-drag-region');
    const localRow = screen.getByTestId('daemon-item-__local__');
    expect(localRow).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('daemon-add-connection-btn')).not.toHaveAttribute(
      'data-tauri-drag-region',
    );
    expect(screen.getByTestId('daemon-settings-btn')).not.toHaveAttribute(
      'data-tauri-drag-region',
    );

    // Drill into detail view: still ONLY the top h-9 strip has data-tauri-drag-region, and detail view clears it safely
    await user.click(localRow);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('daemon-drag-region')).toHaveAttribute('data-tauri-drag-region');
    expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
    const detailView = screen.getByTestId('daemon-detail-view');
    expect(detailView).not.toHaveAttribute('data-tauri-drag-region');
    expect(detailView.className).toContain('pt-12');
    expect(screen.getByTestId('daemon-header')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('daemon-back-btn')).not.toHaveAttribute('data-tauri-drag-region');

    await user.click(screen.getByTestId('daemon-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
  });

  it('keeps active/embedded server row resting background uniform without permanent highlight tint while preserving status indicator', async () => {
    await i18n.changeLanguage('zh');
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({
        daemons: [{ url: 'http://203.0.113.10:17433', token: '', last_used: '2026-12-08T00:00:00Z' }],
        current: '',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'error',
          message: 'client bundle ABI mismatch',
        },
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    const addBtn = screen.getByTestId('daemon-add-connection-btn');
    const localBtn = screen.getByTestId('daemon-item-__local__');
    const localRow = localBtn.parentElement!;
    const remoteBtn = screen.getByTestId('daemon-item-http://203.0.113.10:17433');
    const remoteRow = remoteBtn.parentElement!;

    // Active embedded row still shows its amber status dot and status text
    expect(localBtn).toHaveTextContent('本机');
    expect(localBtn).toHaveTextContent('需要更新');
    expect(localBtn.querySelector('.bg-amber-500')).not.toBeNull();

    // All rows share the same neutral hover/active/focus-visible styling without any permanent active background tint
    for (const el of [addBtn, localRow, localBtn, remoteRow, remoteBtn]) {
      expect(el.className).not.toMatch(/bg-primary/);
    }
    expect(localRow.className).not.toContain('hover:bg-foreground/[0.035]');
    expect(remoteRow.className).not.toContain('hover:bg-foreground/[0.035]');
    expect(addBtn.className).toContain('ride-pressable-row');
    expect(localRow.className).toContain('ride-pressable-row');
    expect(remoteRow.className).toContain('ride-pressable-row');
    expect(localBtn.className).not.toContain('ride-pressable-row');
    expect(remoteBtn.className).not.toContain('ride-pressable-row');
    expect(localBtn.className).toContain('focus-visible:ring-2');
    expect(localBtn.className).toContain('outline-none');
    expect(document.activeElement).toBe(document.body);
  });

  it('animates inline Add Server disclosure with aria-expanded, rotated trigger icons, smooth height/error transitions, and deferred focus', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const daemonSwitch = vi
      .fn()
      .mockRejectedValueOnce({ code: 'transport', message: 'connection refused' })
      .mockResolvedValueOnce({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'https://studio.local',
        bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    const bridge = makeBridge({ daemonSwitch });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });

    const addBtn = screen.getByTestId('daemon-add-connection-btn');
    expect(addBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('daemon-add-form')).not.toBeInTheDocument();

    const svgs = addBtn.querySelectorAll('svg');
    expect(svgs).toHaveLength(2);
    const [plusIcon, chevronIcon] = Array.from(svgs);
    expect(plusIcon.getAttribute('class')).toContain('transition-transform');
    expect(plusIcon.getAttribute('class')).toContain('duration-200');
    expect(plusIcon.getAttribute('class')).toContain('ease-out');
    expect(plusIcon.getAttribute('class')).toContain('motion-reduce:transition-none');
    expect(plusIcon.getAttribute('class')).not.toContain('rotate-45');
    expect(chevronIcon.getAttribute('class')).toContain('transition-transform');
    expect(chevronIcon.getAttribute('class')).toContain('duration-200');
    expect(chevronIcon.getAttribute('class')).toContain('ease-out');
    expect(chevronIcon.getAttribute('class')).toContain('motion-reduce:transition-none');
    expect(chevronIcon.getAttribute('class')).not.toContain('rotate-90');

    // Open inline form: aria-expanded flips, icons rotate, overflow-hidden height wrapper mounts, and URL input receives focus after enter
    await user.click(addBtn);
    expect(addBtn).toHaveAttribute('aria-expanded', 'true');
    expect(plusIcon.getAttribute('class')).toContain('rotate-45');
    expect(chevronIcon.getAttribute('class')).toContain('rotate-90');

    const form = await screen.findByTestId('daemon-add-form');
    const disclosureWrapper = form.parentElement!;
    expect(disclosureWrapper.className).toContain('overflow-hidden');
    expect(screen.getByTestId('daemon-server-card').contains(disclosureWrapper)).toBe(true);

    const urlInput = screen.getByTestId('daemon-add-url-input');
    await waitFor(() => {
      expect(urlInput).toHaveFocus();
    });

    // Failed connection displays animated error line inside the form and clears cleanly when editing URL
    await user.type(urlInput, 'https://bad-host.local');
    await user.click(screen.getByTestId('daemon-add-submit-btn'));
    await waitFor(() => {
      const errorEl = screen.getByTestId('daemon-add-error');
      expect(errorEl).toBeInTheDocument();
      expect(errorEl.className).toContain('overflow-hidden');
      expect(errorEl).toHaveTextContent('The daemon could not be reached.');
    });
    expect(urlInput).toHaveAttribute('aria-invalid', 'true');

    await user.clear(urlInput);
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-add-error')).not.toBeInTheDocument();
    });

    // Cancel collapses form cleanly and resets aria-expanded + icon rotations
    await user.click(screen.getByTestId('daemon-add-cancel-btn'));
    expect(addBtn).toHaveAttribute('aria-expanded', 'false');
    expect(plusIcon.getAttribute('class')).not.toContain('rotate-45');
    expect(chevronIcon.getAttribute('class')).not.toContain('rotate-90');
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-add-form')).not.toBeInTheDocument();
    });

    // Reopen, verify Escape closes, then reopen and submit valid URL into Detail view
    await user.click(addBtn);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-add-url-input')).toHaveFocus();
    });
    await user.keyboard('{Escape}');
    expect(addBtn).toHaveAttribute('aria-expanded', 'false');
    await waitFor(() => {
      expect(screen.queryByTestId('daemon-add-form')).not.toBeInTheDocument();
    });

    await user.click(addBtn);
    await waitFor(() => {
      expect(screen.getByTestId('daemon-add-url-input')).toHaveFocus();
    });
    await user.type(screen.getByTestId('daemon-add-url-input'), 'https://studio.local');
    await user.click(screen.getByTestId('daemon-add-submit-btn'));
    await waitFor(() => {
      expect(daemonSwitch).toHaveBeenLastCalledWith('https://studio.local', null);
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });
  });

  it('stays on the Daemon detail page with no routes and installs a bundle from there via InspectRemote + approval until entry is enabled', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const installedUiModules = [
      {
        id: 'ghcr.io/example/starter-chat',
        storage_key: 'starter-chat',
        version: '0.1.0',
        ui: {
          mode: 'iframe' as const,
          assets: 'ui/chat',
          entry: 'ui/chat/entry.js',
          routes: [
            {
              path: '/chat',
              title: 'Chat',
              placement: 'sidebar' as const,
              order: 1,
              is_default: true,
            },
          ],
          capabilities: [],
        },
      },
    ];
    let currentUiModules: typeof installedUiModules = [];
    const bundleInspectRemote = vi.fn().mockResolvedValue({
      id: 'ghcr.io/example/starter-pack',
      version: '0.1.0',
      protocol: '0.1.2',
      reference: 'ghcr.io/example/starter-pack:protocol-0.1.2',
      digest: 'sha256:1234',
      config_digest: 'sha256:5678',
      permissions: ['host_fs'],
      provides: ['ghcr.io/example/chat-api@0.1.0'],
      total_layer_bytes: 2048,
      missing_layer_bytes: 1024,
      layer_count: 2,
      missing_layer_count: 1,
      signed: false,
    });
    const bundleInstallUrl = vi.fn().mockImplementation(async () => {
      currentUiModules = installedUiModules;
      emitFrame?.({
        type: 'bundle_modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_bundles: ['ghcr.io/example/starter-chat'],
          ui_modules: installedUiModules,
        },
      });
      return { id: 'ghcr.io/example/starter-pack', version: '0.1.0', enabled: true, pending: [] };
    });
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'system', locale: 'zh' }),
      daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      uiModulesList: vi.fn().mockImplementation(async () => currentUiModules),
      bundleCatalog: vi.fn().mockResolvedValue({
        aliases: { starter: 'ghcr.io/example/starter-pack' },
      }),
      bundleInspectRemote,
      bundleInstallUrl,
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emitFrame = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeDisabled();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('daemon-install-toggle-btn'));
    await user.type(
      screen.getByTestId('daemon-bundle-install-input'),
      'ghcr.io/example/starter-pack',
    );
    await user.click(screen.getByTestId('bundle-install-url-btn'));

    await waitFor(() => {
      expect(bundleInspectRemote).toHaveBeenCalledWith('ghcr.io/example/starter-pack');
      expect(screen.getByRole('dialog')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: '审批并启用' }));

    await waitFor(() => {
      expect(bundleInstallUrl).toHaveBeenCalledWith('ghcr.io/example/starter-pack', ['host_fs']);
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });

    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });
  });

  it('recognizes owner/repo and github:owner/repo shorthands in looksLikeOciSpec consistently with backend is_oci_spec', () => {
    expect(looksLikeOciSpec('ghcr.io/sheason2019/ride-std')).toBe(true);
    expect(looksLikeOciSpec('oci://localhost:5000/org/bundle:v1')).toBe(true);
    expect(looksLikeOciSpec('owner/repo')).toBe(true);
    expect(looksLikeOciSpec('owner/repo@v0.1.0')).toBe(true);
    expect(looksLikeOciSpec('github:owner/repo')).toBe(true);
    expect(looksLikeOciSpec('github.com/owner/repo@v0.1.0')).toBe(true);
    expect(looksLikeOciSpec('./dist/bundle.oci.tar')).toBe(false);
    expect(looksLikeOciSpec('https://example.com/bundle.zip')).toBe(false);
    expect(looksLikeOciSpec('/tmp/bundle.oci')).toBe(false);
  });

  it('paints the connect dialog primary action as solid primary', async () => {
    await i18n.changeLanguage('en');
    render(
      <DaemonConnectDialog
        open
        initialUrl="https://remote.example"
        initialFailure={null}
        onOpenChange={vi.fn()}
        onConnect={vi.fn().mockResolvedValue(null)}
      />,
    );

    const connectBtn = await screen.findByTestId('daemon-dialog-connect-btn');
    const classes = connectBtn.className.split(/\s+/);
    expect(classes).toContain('bg-primary');
    expect(classes).toContain('text-primary-foreground');
    expect(classes).not.toContain('bg-primary/10');
  });

  it('shows only explicit modules on Daemon detail and drills into recursive dependency trees in Module detail', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const chatId = 'ghcr.io/sheason2019/ride-std/ride-std-chat';
    const clientId = 'ghcr.io/sheason2019/ride-std/ride-std-client';
    const agentId = 'ghcr.io/sheason2019/ride-std/ride-std-agent';
    const optionalIface = 'ghcr.io/sheason2019/ride-api/optional';

    const bundles: BundleView[] = [
      {
        id: chatId,
        storage_key: 'ride-std-chat',
        version: '0.1.2',
        enabled: true,
        explicit: true,
        provides: ['ghcr.io/sheason2019/ride-api/chat@0.1.0'],
        dependencies: [
          {
            interface: 'ghcr.io/sheason2019/ride-api/client',
            version: '0.1.0',
            default_impl: clientId,
          },
        ],
        declared_permissions: [],
        approved_permissions: [],
        pending_permissions: [],
        essential: false,
        order: 0,
        source: null,
        installed_at: '2026-12-17T00:00:00Z',
        last_error: null,
      },
      {
        id: clientId,
        storage_key: 'ride-std-client',
        version: '0.1.2',
        enabled: true,
        explicit: false,
        provides: ['ghcr.io/sheason2019/ride-api/client@0.1.0'],
        dependencies: [
          {
            interface: 'ghcr.io/sheason2019/ride-api/agent',
            version: '0.1.0',
            default_impl: agentId,
          },
          {
            interface: optionalIface,
            version: '0.1.0',
            optional: true,
          },
        ],
        declared_permissions: [],
        approved_permissions: [],
        pending_permissions: [],
        essential: false,
        order: 1,
        source: null,
        installed_at: '2026-12-17T00:00:00Z',
        last_error: null,
      },
      {
        id: agentId,
        storage_key: 'ride-std-agent',
        version: '0.1.2',
        enabled: true,
        explicit: false,
        provides: ['ghcr.io/sheason2019/ride-api/agent@0.1.0'],
        dependencies: [],
        declared_permissions: [],
        approved_permissions: [],
        pending_permissions: [],
        essential: false,
        order: 2,
        source: null,
        installed_at: '2026-12-17T00:00:00Z',
        last_error: null,
      },
    ];

    const bridge = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        bundle_sync: { phase: 'ready', module_count: 3, ui_module_count: 1 },
      }),
      bundlesList: vi.fn().mockResolvedValue(bundles),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
    });

    // Only explicitly installed modules appear on Daemon detail, plus subtle hidden deps count
    expect(screen.getByTestId(`daemon-bundle-row-${chatId}`)).toBeInTheDocument();
    expect(screen.queryByTestId(`daemon-bundle-row-${clientId}`)).not.toBeInTheDocument();
    expect(screen.queryByTestId(`daemon-bundle-row-${agentId}`)).not.toBeInTheDocument();
    expect(screen.getByTestId('daemon-extensions-header')).toHaveTextContent('+2 deps');

    // Drill into explicit root module's detail page
    await user.click(screen.getByTestId(`daemon-bundle-toggle-${chatId}`));
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });

    const chatHeader = screen.getByTestId('module-detail-header');
    const chatBackBtn = screen.getByTestId('module-detail-back-btn');
    const chatMeta = screen.getByTestId('module-detail-meta');
    const chatPrimaryBtn = screen.getByTestId('module-primary-action-btn');
    expect(chatHeader.className).toContain('items-center');
    expect(chatHeader.children[0]).toBe(chatBackBtn);
    expect(chatHeader.children[1].contains(chatMeta)).toBe(true);
    expect(chatHeader).toHaveTextContent('ride-std-chat');
    expect(chatMeta.className).toContain('truncate');
    expect(chatMeta).toHaveTextContent(`${chatId} · 0.1.2`);
    expect(chatHeader.children[2].contains(chatPrimaryBtn)).toBe(true);
    expect(screen.getByTestId('module-detail-card')).toHaveTextContent('Explicit');

    // Complete recursive dependency tree renders direct, transitive, and missing optional nodes
    const depsTree = screen.getByTestId('module-deps-tree');
    expect(within(depsTree).getByTestId(`module-dep-item-${clientId}`)).toBeInTheDocument();
    expect(within(depsTree).getByTestId(`module-dep-item-${agentId}`)).toBeInTheDocument();
    const missingOpt = within(depsTree).getByTestId(`module-dep-missing-${optionalIface}`);
    expect(missingOpt).toHaveTextContent('Optional (not installed)');

    // Clicking a transitive dependency drills deeper into that dependency's detail view
    await user.click(within(depsTree).getByTestId(`module-dep-item-${agentId}`));
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-meta')).toHaveTextContent(`${agentId} · 0.1.2`);
    });
    expect(screen.getByTestId('module-detail-card')).toHaveTextContent('Dependency');

    // Stepping back pops agent -> chat -> daemon detail cleanly
    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-meta')).toHaveTextContent(`${chatId} · 0.1.2`);
    });
    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
    });
  });
});
