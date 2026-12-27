import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import { CentralConnectDialog } from '../components/CentralConnectDialog';
import { looksLikeOciSpec } from '../state/useModuleManager';
import type { HostBridge } from '../state/hostBridge';
import type {
  CentralStatusMap,
  HostEventFrame,
  ModuleView,
  SyncedUiModule,
} from '../state/hostTypes';

const sampleRideStdUiModules: SyncedUiModule[] = [
  {
    id: 'ghcr.io/sheason2019/ride-std-chat',
    storage_key: 'ride-std-chat',
    version: '0.1.0',
    ui_sha256: 'sha-chat',
    origin_url: 'http://ride-std-chat.localhost:41000',
    host_role: 'peer',
  },
];

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    centralsLoad: vi.fn().mockResolvedValue({
      centrals: [{ url: 'https://central.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
      current: '',
      token: '',
    }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: false,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'connecting' },
    }),
    centralSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'https://central.example',
      module_sync: { phase: 'ready', module_count: 2, ui_module_count: 2 },
    }),
    centralForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({
      id: 'ride-std',
      version: '0.1.0',
      enabled: false,
      pending: ['kernel/host/fs', 'kernel/host/exec'],
    }),
    moduleInstallBytes: vi.fn().mockResolvedValue({
      id: 'local-std',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    candidateList: vi.fn().mockResolvedValue({ sources: [], modules: [] }),
    candidateUpgrade: vi.fn().mockResolvedValue({ results: [], succeeded: 0, failed: 0 }),
    moduleSetEnabled: vi.fn().mockResolvedValue({
      id: 'ride-std',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    moduleRemove: vi.fn().mockResolvedValue({}),
    modulesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncModules: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

describe('Two-tier Central management & workspace shell (Sparse Two-View Drill-Down)', () => {
  it('opens centered Central list by default, adjusts theme/locale via bottom-right settings icon, drills into detail and back, and enters Tier-2 workspace', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const centralState = {
      centrals: [{ url: 'https://central.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
      current: '',
      token: '',
    };
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'system', locale: 'system' }),
      centralsLoad: vi.fn().mockImplementation(async () => ({ ...centralState })),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      uiModulesList: vi.fn().mockImplementation(async () =>
        centralState.current ? sampleRideStdUiModules : [],
      ),
      centralSwitch: vi.fn().mockImplementation(async (targetUrl: string) => {
        centralState.current = targetUrl;
        return {
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: targetUrl || 'http://127.0.0.1:17433',
          module_sync: { phase: 'ready', module_count: 14, ui_module_count: 1 },
        };
      }),
    });

    render(<App bridge={bridge} />);

    // Cold start stays on View 1 centered Central list even when local central is already connection_ready with 0 modules
    await waitFor(() => {
      expect(screen.getByTestId('central-screen')).toBeInTheDocument();
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });

    expect(screen.queryByTestId('central-sidebar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-detail-view')).not.toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
        expect(screen.queryByTestId('central-connections-card')).not.toBeInTheDocument();
    expect(screen.queryByTestId('settings-modules-tab')).not.toBeInTheDocument();

    // Tier-1 mounts as an absolute overlay layer, never as an in-flow flex sibling,
    // so Tier-2's bottom navigation bar cannot squeeze this layer mid-transition
    const tier1Layer = screen.getByTestId('central-screen').parentElement!;
    expect(tier1Layer.className).toContain('absolute');
    expect(tier1Layer.className).toContain('inset-0');
    expect(tier1Layer.className).not.toContain('flex-1');

    // The drill's sideways slide must stay inside the scrollport: with overflow-x
    // left at its computed auto, the slide's rightward overflow grows a classic
    // horizontal scrollbar mid-transition, shrinking clientHeight by 6px and
    // snapping the centered rows (and the bottom action row) up, then back down
    const centralMain = screen.getByTestId('central-screen').querySelector('main');
    expect(centralMain?.className).toContain('overflow-x-hidden');
    expect(centralMain?.className).toContain('overflow-y-auto');

    // Zero duplicate top-right dropdown labels visible up front
    expect(screen.queryAllByText('跟随系统')).toHaveLength(0);
    expect(screen.queryAllByText('System')).toHaveLength(0);

    // Lists local and remote centrals + add server as first row inside glass card + centered title without Ride icon
    const listView = screen.getByTestId('central-list-view');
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

    const listTitle = screen.getByTestId('central-list-title');
    await waitFor(() => {
      expect(listTitle).toHaveTextContent('Select Central');
    });
    expect(listTitle.className).toContain('text-center');

    const serverCard = screen.getByTestId('central-server-card');
    expect(serverCard.className).toContain('glass-pane-card');

    // Symmetric 3-row centering structure: title row (justify-end), card row (auto), bottom counterweight row (justify-start)
    expect(listView.children).toHaveLength(3);
    expect(listView.children[0].contains(listTitle)).toBe(true);
    expect(listView.children[0].className).toContain('justify-end');
    expect(listView.children[1]).toBe(serverCard);
    expect(listView.children[2].className).toContain('justify-start');

    const addBtn = screen.getByTestId('central-add-connection-btn');
    expect(addBtn).toHaveTextContent('Add Central');
    expect(serverCard.firstElementChild?.contains(addBtn)).toBe(true);

    expect(screen.getByTestId('central-item-__local__')).toBeInTheDocument();
    expect(screen.getByTestId('central-item-__local__')).not.toHaveTextContent('127.0.0.1');
    const remoteBtn = screen.getByTestId('central-item-https://central.example');
    expect(remoteBtn).toBeInTheDocument();

    // Deletable row places ChevronRight before collapsible trash wrapper (0-width by default, expands on hover/focus-within)
    const remoteRow = remoteBtn.parentElement!;
    const trashWrap = screen.getByTestId('central-item-trash-wrap-https://central.example');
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

    const settingsBtn = screen.getByTestId('central-settings-btn');
    expect(settingsBtn).toHaveTextContent('');

    // Clicking bottom-right settings icon opens theme & locale controls
    await user.click(settingsBtn);
    await waitFor(() => {
      expect(screen.getByTestId('central-settings-popover')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('settings-theme-dark'));
    expect(bridge.statePatch).toHaveBeenCalledWith({ theme: 'dark' });
    await user.click(screen.getByTestId('settings-locale-zh'));
    expect(bridge.statePatch).toHaveBeenCalledWith({ locale: 'zh' });
    await waitFor(() => {
      expect(screen.getByTestId('central-list-title')).toHaveTextContent('选择 Central');
      expect(screen.getByTestId('central-add-connection-btn')).toHaveTextContent('添加 Central');
    });
    await user.click(screen.getByTestId('settings-locale-en'));
    expect(bridge.statePatch).toHaveBeenCalledWith({ locale: 'en' });
    await waitFor(() => {
      expect(screen.getByTestId('central-list-title')).toHaveTextContent('Select Central');
      expect(screen.getByTestId('central-add-connection-btn')).toHaveTextContent('Add Central');
    });

    // Close settings popover
    await user.keyboard('{Escape}');

    // Clicking local central (connected, no modules yet) transitions cleanly into View 2 without Central-level warning pane
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('central-header')).toBeInTheDocument();
      expect(screen.getByTestId('central-extensions-card')).toBeInTheDocument();
    });

    // Central heading sits directly on the translucent canvas (no identity card wrapper, no top back button)
    expect(screen.queryByTestId('central-identity-card')).not.toBeInTheDocument();
    const centralHeader = screen.getByTestId('central-header');
    expect(centralHeader.className).not.toMatch(/glass-pane|glass-mosaic|shadow-/);
    expect(screen.queryByTestId('central-status-banner')).not.toBeInTheDocument();
    expect(centralHeader).not.toHaveTextContent('Setup needed');
    expect(screen.queryByRole('button', { name: 'Reconnect' })).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-connect-btn')).not.toBeInTheDocument();

    // Extensions header + install action live inside the unified extensions glass card
    const extensionsCard = screen.getByTestId('central-extensions-card');
    expect(extensionsCard.className).toContain('glass-pane-card');
    expect(extensionsCard.contains(screen.getByTestId('central-extensions-header'))).toBe(true);
    expect(extensionsCard.contains(screen.getByTestId('central-install-toggle-btn'))).toBe(true);
    expect(extensionsCard).toHaveTextContent('No modules are installed yet.');

    // Symmetric 3-row vertical centering around the extensions glass card + unified header (Back | Title+truncate endpoint | Enter server)
    const detailView = screen.getByTestId('central-detail-view');
    expect(detailView.className).toContain('grid');
    expect(detailView.className).toContain('grid-rows-[1fr_auto_1fr]');
    expect(detailView.className).toContain('flex-1');
    // Same vertical padding as the list view (pb-20 clears the fixed bottom-right settings button)
    expect(detailView.className).toContain('pt-12');
    expect(detailView.className).toContain('pb-20');
    expect(detailView.className).toContain('sm:pt-14');
    expect(detailView.children).toHaveLength(3);
    expect(detailView.children[0].contains(centralHeader)).toBe(true);
    expect(detailView.children[0].className).toContain('justify-end');
    expect(detailView.children[1].contains(screen.getByTestId('central-entries-section'))).toBe(true);
    expect(detailView.children[1].contains(extensionsCard)).toBe(true);
    expect(screen.queryByTestId('central-detail-actions')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-enter-workspace-btn')).not.toBeInTheDocument();
    expect(screen.getByTestId('central-enter-server-btn')).toHaveAttribute('data-variant', 'default');
    expect(screen.getByTestId('central-enter-server-btn')).toBeDisabled();

    const backBtn = screen.getByTestId('central-back-btn');
    expect(centralHeader.className).toContain('flex');
    expect(centralHeader.className).toContain('items-center');
    expect(centralHeader.children[0]).toBe(backBtn);
    expect(centralHeader).not.toHaveTextContent('127.0.0.1');
    expect(screen.queryByTestId('central-endpoint-meta')).not.toBeInTheDocument();
    expect(backBtn).toHaveTextContent('');
    expect(backBtn).toHaveAccessibleName('Back');
    expect(backBtn.querySelector('svg')).not.toBeNull();
    expect(screen.getByTestId('central-entries-empty')).toHaveTextContent(
      'No web entries are available yet. Install a module with web access first.',
    );

    // popLayout drill: the detail view mounts immediately while the list
    // cross-fades out of flow, so absence assertions wait for the fade.
    await waitFor(() => {
      expect(screen.queryByTestId('central-list-view')).not.toBeInTheDocument();
    });
    expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-module-install-input')).not.toBeInTheDocument();
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();

    // Clicking Back returns to View 1 centered Central list before entering workspace
    await user.click(backBtn);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
      expect(screen.queryByTestId('central-detail-view')).not.toBeInTheDocument();
    });

    // Clicking a remote central connects and transitions into View 2, hiding healthy status strip and showing Entries card without Reconnect
    await user.click(screen.getByTestId('central-item-https://central.example'));
    expect(bridge.centralSwitch).toHaveBeenCalledWith('https://central.example', null);
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('central-header')).toHaveTextContent('central.example');
      expect(screen.getByTestId('central-header')).not.toHaveTextContent('Ready');
      expect(
        screen.getByTestId('central-header').textContent?.match(/central\.example/g),
      ).toHaveLength(1);
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
      expect(screen.queryByRole('button', { name: 'Reconnect' })).not.toBeInTheDocument();
      expect(screen.queryByTestId('central-status-banner')).not.toBeInTheDocument();
    });
    expect(screen.queryByTestId('central-entry-ride-std-chat')).not.toBeInTheDocument();

    // Clicking "Enter server" opens the entries dialog; clicking an entry opens Tier-2 workspace under LazyMotion strict and mounts L2 iframe.
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-entries-dialog')).toBeInTheDocument();
      expect(screen.getByText('Choose an entry')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-entry-ride-std-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('module-frame-iframe-ride-std-chat')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();
    });

    // Tier-2 mounts as the same absolute overlay layer, never as an in-flow flex sibling
    const tier2Layer = screen.getByTestId('host-ready-screen').closest('.inset-0')!;
    expect(tier2Layer.className).toContain('absolute');
    expect(tier2Layer.className).not.toContain('flex-1');
  });

  it('hides package permissions by default and reveals them on row click in Central Detail', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const sampleModules: ModuleView[] = [
      {
        id: 'ride-std',
        storage_key: 'ride-std',
        version: '0.4.2',
        enabled: true,
        required_permissions: [
          {
            permission: 'kernel/host/fs',
            provider: 'host/kernel',
            description: 'Read and write host filesystem',
            default_permission: 'approve',
            decision: 'allow',
          },
          {
            permission: 'kernel/host/exec',
            provider: 'host/kernel',
            description: 'Run host processes',
            default_permission: 'approve',
            decision: 'allow',
          },
        ],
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
      centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      }),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
      modulesList: vi.fn().mockResolvedValue(sampleModules),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();

    // Drill into local central detail
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-module-row-ride-std')).toBeInTheDocument();
    });

    // Healthy state: status banner hidden; details live inside the Module Detail drill-down
    expect(screen.queryByTestId('central-status-banner')).not.toBeInTheDocument();
    const moduleRow = screen.getByTestId('central-module-row-ride-std');
    const toggleBtn = screen.getByTestId('central-module-toggle-ride-std');
    const rowHeader = toggleBtn.parentElement!;
    expect(moduleRow).toHaveTextContent('0.4.2');
    expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
    expect(within(moduleRow).queryByRole('button', { name: '停用' })).not.toBeInTheDocument();

    // Seamless full-row press feedback (scale only, constant bg) + ::after stretched hit overlay
    expect(rowHeader.className).toContain('relative');
    expect(rowHeader.className).toContain('ride-pressable-row');
    expect(rowHeader.className).not.toContain('hover:bg-foreground/[0.03]');
    expect(toggleBtn.className).toContain('after:absolute');
    expect(toggleBtn.className).toContain('after:inset-0');
    expect(toggleBtn.className).toContain("after:content-['']");
    expect(toggleBtn.className).toContain('cursor-pointer');
    expect(toggleBtn.className).toContain('text-left');

    // Clicking the row drills into Module Detail with unified header, deps list, permissions, and bottom actions
    await user.click(toggleBtn);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });
    const moduleView = screen.getByTestId('module-detail-view');
    const moduleHeader = within(moduleView).getByTestId('module-detail-header');
    expect(moduleHeader.className).toContain('items-center');
    expect(moduleHeader.children[0]).toBe(within(moduleView).getByTestId('module-detail-back-btn'));
    expect(within(moduleView).getByTestId('module-detail-meta')).toHaveTextContent('0.4.2');
    expect(within(moduleView).getByTestId('module-deps-tree')).toBeInTheDocument();
    expect(within(moduleView).queryByTestId('module-provides-list')).not.toBeInTheDocument();

    const permsList = within(moduleView).getByTestId('module-permissions-list');
    expect(permsList.tagName).toBe('UL');
    const permItems = within(permsList).getAllByRole('listitem');
    expect(permItems).toHaveLength(2);
    expect(permItems[0]).toHaveTextContent('kernel/host/fs');
    expect(permItems[0]).toHaveTextContent('读写宿主机文件系统（以 /host 暴露的真实根目录）');
    expect(permItems[1]).toHaveTextContent('kernel/host/exec');
    expect(permItems[1]).toHaveTextContent('运行宿主机进程（bash、stdio）');

    // Clicking Back returns to Central Detail cleanly
    await user.click(within(moduleView).getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
    });
  });

  it('shows the clean central version without git hash or peer version on local detail when versions match', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      moduleVersion: vi.fn().mockResolvedValue({
        peer: { version: '0.1.1', git_sha: 'cafe0101dead' },
        central: { version: '0.1.1-debug', git_sha: 'beef0202beef' },
      }),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-header')).toHaveTextContent('Central 版本 0.1.1');
    });

    const header = screen.getByTestId('central-header');
    expect(header).toHaveTextContent('本机');
    expect(header).not.toHaveTextContent('127.0.0.1');
    expect(screen.getByTestId('central-endpoint-meta')).toHaveTextContent('Central 版本 0.1.1');
    expect(header).not.toHaveTextContent('cafe0101');
    expect(header).not.toHaveTextContent('beef0202');
    expect(header).not.toHaveTextContent('0.1.1-debug');
    expect(header).not.toHaveTextContent('Peer');
    expect(screen.queryByTestId('central-version-mismatch')).not.toBeInTheDocument();
  });

  it('refetches the central version on switch and warns only when the remote central version mismatches the peer', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let centralInfo: { version: string; git_sha: string } = {
      version: '0.1.1',
      git_sha: 'cafe0101dead',
    };
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({
        centrals: [{ url: 'https://central.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
        current: '',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      centralSwitch: vi.fn().mockImplementation(async (targetUrl: string) => {
        centralInfo = targetUrl
          ? { version: '0.1.0', git_sha: 'beef0202beef' }
          : { version: '0.1.1', git_sha: 'cafe0101dead' };
        return {
          ready: true,
          connection_ready: true,
          ui_module_count: 1,
          url: targetUrl || 'http://127.0.0.1:17433',
          module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
        };
      }),
      moduleVersion: vi.fn().mockImplementation(async () => ({
        peer: { version: '0.1.1', git_sha: 'cafe0101dead' },
        central: centralInfo,
      })),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-header')).toHaveTextContent('Central 版本 0.1.1');
    });
    expect(screen.queryByTestId('central-version-mismatch')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('central-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-item-https://central.example'));
    await waitFor(() => {
      expect(screen.getByTestId('central-header')).toHaveTextContent('Central 版本 0.1.0');
      expect(screen.getByTestId('central-version-mismatch')).toBeInTheDocument();
    });

    const header = screen.getByTestId('central-header');
    expect(header).not.toHaveTextContent('cafe0101');
    expect(header).not.toHaveTextContent('beef0202');
    expect(screen.getByTestId('central-version-mismatch')).toHaveTextContent('版本不匹配');
    expect(screen.getByTestId('central-version-mismatch')).toHaveTextContent('0.1.0');
    expect(screen.getByTestId('central-version-mismatch')).toHaveTextContent('0.1.1');
  });

  it('stays on standalone Central management page when initial central boot fails and recovers on Retry in Detail view', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bootStatus = vi.fn().mockResolvedValue({
      ready: false,
      connection_ready: false,
      ui_module_count: 0,
      url: '',
      module_sync: { phase: 'error', message: 'connection refused' },
      error: { code: 'transport', message: 'connection refused' },
    });
    const bootRetry = vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    });
    const bridge = makeBridge({
      bootStatus,
      bootRetry,
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    expect(bootStatus).toHaveBeenCalledWith();
    expect(bootRetry).not.toHaveBeenCalled();
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-sidebar')).not.toBeInTheDocument();

    // Drill into local central detail to inspect disconnection and waiting entries empty state + retry
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByText('Not connected to a Central')).toBeInTheDocument();
      expect(screen.getByTestId('central-enter-server-btn')).toBeDisabled();
      expect(screen.getByTestId('central-status-banner').className).toContain('glass-mosaic-rose');
    });
    expect(screen.queryByTestId('central-identity-card')).not.toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Reconnect' })).not.toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'retry' }));
    await waitFor(() => {
      expect(bootRetry).toHaveBeenCalledTimes(1);
      expect(screen.queryByTestId('central-status-banner')).not.toBeInTheDocument();
      expect(screen.getByText('No modules are installed yet.')).toBeInTheDocument();
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
  });

  it('opens install dialog from header action, installs ride-std, approves permissions, and enters Tier-2 L2 Chat iframe', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    let enabled = false;
    const bridge = makeBridge({
      moduleSetEnabled: vi.fn().mockImplementation(async () => {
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
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    // Drill into local central detail
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    // Install dialog stays closed by default; no inline install form on the detail page
    expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-module-install-input')).not.toBeInTheDocument();

    // Header action opens the install dialog with the full form
    await user.click(screen.getByTestId('central-install-toggle-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-module-install-dialog')).toBeInTheDocument();
    });

    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ride-org/ride-std');
    await user.click(screen.getByTestId('module-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByText('Approve ride-std')).toBeInTheDocument();
      expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    });
    await user.click(screen.getByRole('button', { name: 'Approve and enable' }));
    expect(bridge.moduleSetEnabled).toHaveBeenCalledWith('ride-std', true, [
      'kernel/host/fs',
      'kernel/host/exec',
    ]);

    act(() => {
      eventCb!({
        type: 'module_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 1 },
      });
      eventCb!({
        type: 'ui_modules',
        data: sampleRideStdUiModules,
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });

    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.getByTestId('module-frame-iframe-ride-std-chat')).toBeInTheDocument();
    });
  });

  it('pre-inspects OCI spec permissions before pulling layers', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge({
      moduleInspectRemote: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        protocol: '0.1.2',
        reference: 'ghcr.io/ride/oci-demo:protocol-0.1.2',
        digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        config_digest: 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        permissions: ['kernel/host/fs', 'kernel/host/exec'],
        total_layer_bytes: 1024,
        missing_layer_bytes: 512,
        layer_count: 2,
        missing_layer_count: 1,
      }),
      moduleInstallUrl: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        enabled: true,
        pending: [],
      }),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ghcr.io/ride/oci-demo');
    await user.click(screen.getByTestId('module-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    });
    expect(bridge.moduleInspectRemote).toHaveBeenCalledWith('ghcr.io/ride/oci-demo');
    expect(bridge.moduleInstallUrl).not.toHaveBeenCalled();

    await user.click(screen.getByRole('button', { name: 'Approve and enable' }));
    await waitFor(() => {
      expect(bridge.moduleInstallUrl).toHaveBeenCalledWith('ghcr.io/ride/oci-demo', [
        'kernel/host/fs',
        'kernel/host/exec',
      ]);
    });
  });

  it('shows the real backend error inside the approval dialog on failure', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge({
      moduleInspectRemote: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        protocol: '0.1.2',
        reference: 'ghcr.io/ride/oci-demo:protocol-0.1.2',
        digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        config_digest: 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        permissions: ['kernel/host/fs'],
        total_layer_bytes: 1024,
        missing_layer_bytes: 512,
        layer_count: 2,
        missing_layer_count: 1,
      }),
      moduleInstallUrl: vi.fn().mockRejectedValue({
        code: 'refused',
        message: 'module `oci-demo` init failed: Operation not permitted (os error 63)',
        status: null,
        detail: null,
      }),
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ghcr.io/ride/oci-demo');
    await user.click(screen.getByTestId('module-install-url-btn'));
    await waitFor(() => {
      expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('module-approve-confirm-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('module-approval-error')).toHaveTextContent(
        'module `oci-demo` init failed: Operation not permitted (os error 63)',
      );
    });
    expect(screen.queryByText('[object Object]')).not.toBeInTheDocument();
    expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    expect(screen.getByTestId('module-approve-confirm-btn')).not.toBeDisabled();
    expect(bridge.moduleInstallUrl).toHaveBeenCalledWith('ghcr.io/ride/oci-demo', ['kernel/host/fs']);
  });

  it('disables approve and cancel while the approval install is in flight', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let resolveInstall: (value: unknown) => void = () => {};
    const moduleInstallUrl = vi.fn().mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveInstall = resolve;
        }),
    );
    const bridge = makeBridge({
      moduleInspectRemote: vi.fn().mockResolvedValue({
        id: 'ghcr.io/ride/oci-demo',
        version: '0.2.0',
        protocol: '0.1.2',
        reference: 'ghcr.io/ride/oci-demo:protocol-0.1.2',
        digest: 'sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
        config_digest: 'sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb',
        permissions: ['kernel/host/fs'],
        total_layer_bytes: 1024,
        missing_layer_bytes: 512,
        layer_count: 2,
        missing_layer_count: 1,
      }),
      moduleInstallUrl,
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'ghcr.io/ride/oci-demo');
    await user.click(screen.getByTestId('module-install-url-btn'));
    await waitFor(() => {
      expect(screen.getByText('Approve ghcr.io/ride/oci-demo')).toBeInTheDocument();
    });

    const confirm = screen.getByTestId('module-approve-confirm-btn');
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
    expect(moduleInstallUrl).toHaveBeenCalledTimes(1);

    resolveInstall({ id: 'ghcr.io/ride/oci-demo', version: '0.2.0', enabled: true, pending: [] });
    await waitFor(() => {
      expect(screen.queryByTestId('module-approve-confirm-btn')).not.toBeInTheDocument();
    });
    expect(moduleInstallUrl).toHaveBeenCalledWith('ghcr.io/ride/oci-demo', ['kernel/host/fs']);
  });

  it('keeps the module install dialog closed by default and shows the full form on demand', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    render(<App bridge={makeBridge()} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
    });

    expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    expect(screen.queryByTestId('central-module-install-input')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('central-install-toggle-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-module-install-dialog')).toBeInTheDocument();
    });
    expect(screen.getByTestId('central-module-install-input')).toBeInTheDocument();
    expect(screen.getByTestId('central-module-install-archive-btn')).toBeInTheDocument();
    expect(screen.getByTestId('central-module-install-cancel-btn')).toBeInTheDocument();
    expect(screen.getByTestId('module-install-url-btn')).toBeDisabled();

    await user.click(screen.getByTestId('central-module-install-cancel-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    });
  });

  it('keeps the install dialog open with the error and typed spec on failure, then closes on success', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const moduleInstallUrl = vi
      .fn()
      .mockRejectedValueOnce(new Error('install boom'))
      .mockResolvedValue({ id: 'demo', version: '0.1.0', enabled: true, pending: [] });
    render(<App bridge={makeBridge({ moduleInstallUrl })} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'org/demo');
    await user.click(screen.getByTestId('module-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('central-module-install-dialog')).toHaveTextContent(
        'install boom',
      );
    });
    expect(screen.getByTestId('central-module-install-input')).toHaveValue('org/demo');
    expect(screen.getByTestId('module-install-url-btn')).not.toBeDisabled();

    await user.click(screen.getByTestId('module-install-url-btn'));
    await waitFor(() => {
      expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    });
    expect(moduleInstallUrl).toHaveBeenCalledTimes(2);
    expect(moduleInstallUrl).toHaveBeenCalledWith('org/demo', []);
  });

  it('disables install submit and cancel while installation is in flight', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let resolveInstall: (value: unknown) => void = () => {};
    const moduleInstallUrl = vi.fn().mockImplementation(
      () =>
        new Promise((resolve) => {
          resolveInstall = resolve;
        }),
    );
    render(<App bridge={makeBridge({ moduleInstallUrl })} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-install-toggle-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-install-toggle-btn'));
    const input = await screen.findByLabelText('Module link');
    await user.type(input, 'org/demo');
    await user.click(screen.getByTestId('module-install-url-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('module-install-url-btn')).toBeDisabled();
    });
    expect(screen.getByTestId('central-module-install-cancel-btn')).toBeDisabled();
    expect(screen.getByTestId('central-module-install-input')).toBeDisabled();
    const installRing = screen
      .getByTestId('module-install-url-btn')
      .querySelector('[role="progressbar"]')!;
    expect(installRing.getAttribute('class')?.split(/\s+/)).toContain('ride-spinner');
    expect(installRing.getAttribute('class')?.split(/\s+/)).not.toContain('text-primary');
    expect(installRing.querySelector('path')?.getAttribute('stroke')).toBe('currentColor');

    resolveInstall({ id: 'demo', version: '0.1.0', enabled: true, pending: [] });
    await waitFor(() => {
      expect(screen.queryByTestId('central-module-install-dialog')).not.toBeInTheDocument();
    });
  });

  it('stays on Tier-1 Central page on Ready/Connected events, enters Tier-2 only on explicit click, stays on Tier-1 when returning, and returns to the Central detail page when ui_modules become empty', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-screen')).toBeInTheDocument();
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    act(() => {
      eventCb!({
        type: 'module_sync',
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

    // Initial Ready/Connected events must NOT auto-leave Tier-1 Central selection page
    await waitFor(() => {
      expect(screen.getByTestId('central-item-__local__')).toHaveTextContent('就绪');
    });
    expect(screen.getByTestId('central-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();

    // Explicit drill-down + clicking an entry enters Tier-2 ResponsiveScaffold
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-drawer-trigger')).not.toBeInTheDocument();
      expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();
    });

    const win = window as unknown as { __rideHandleBack?: () => boolean };
    act(() => {
      expect(win.__rideHandleBack!()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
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
        type: 'module_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 1 },
      });
    });
    expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });

    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('central-screen')).not.toBeInTheDocument();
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
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    act(() => {
      eventCb!({ type: 'connection_state', data: { phase: 'disconnected' } });
    });
    await waitFor(() => {
      expect(screen.getByTestId('central-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });

    // Reconnecting in background after disconnect stays on Tier-1 Central page until user explicitly enters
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
        type: 'module_sync',
        data: { phase: 'ready', module_count: 10, ui_module_count: 0 },
      });
    });
    expect(screen.getByTestId('central-screen')).toBeInTheDocument();
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
  });

  it('switches to a connecting remote central, waits for Ready/Connected on Tier-1 Detail view, and enters Tier-2 smoothly on click', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({
        centrals: [{ url: 'https://remote.example', token: 'tok', last_used: '2026-12-09T00:00:00Z' }],
        current: '',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      centralSwitch: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'https://remote.example',
        module_sync: { phase: 'connecting' },
      }),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-item-https://remote.example'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('central-status-banner')).toBeInTheDocument();
      expect(screen.getByTestId('central-enter-server-btn')).toBeDisabled();
    });

    act(() => {
      eventCb!({
        type: 'module_sync',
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

    // Remains on Detail view with entry ready; does not auto-jump before explicit click
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
      expect(screen.queryByTestId('central-status-banner')).not.toBeInTheDocument();
    });
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('module-frame-iframe-ride-std-chat')).toBeInTheDocument();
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
      const syncModules = vi
        .fn()
        .mockRejectedValueOnce({ code: 'api', message: 'peer module ABI mismatch (retry)' });
      const bridge = makeBridge({
        stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
        centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
        bootStatus: vi.fn().mockResolvedValue({
          ready: true,
          connection_ready: false,
          ui_module_count: 0,
          url: 'http://127.0.0.1:17433',
          module_sync: {
            phase: 'error',
            message: 'peer module ABI mismatch: host expects 0.1.0',
          },
        }),
        modulesList: vi.fn().mockResolvedValue([
          {
            id: 'ride-std',
            storage_key: 'ride-std',
            version: '0.0.9',
            enabled: true,
            has_wasm: true,
            essential: true,
            order: 0,
            source: 'builtin',
            installed_at: '2026-12-07T00:00:00Z',
            last_error: null,
          },
        ]),
        syncModules,
      });

      const { container } = render(<App bridge={bridge} />);

      await waitFor(() => {
        expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
      });

      // Active row displays status indicator before drilling in
      expect(screen.getByTestId('central-item-__local__')).toHaveTextContent('需要更新');

      // Drill into Detail view: central heading sits directly on background, extension card stays compact
      await user.click(screen.getByTestId('central-item-__local__'));
      await waitFor(() => {
        expect(screen.getByTestId('module-incompatible-btn-ride-std')).toBeInTheDocument();
      });

      expect(screen.queryByTestId('central-identity-card')).not.toBeInTheDocument();
      expect(screen.queryByRole('button', { name: '重新连接' })).not.toBeInTheDocument();
      expect(screen.queryByTestId('central-connect-btn')).not.toBeInTheDocument();
      expect(screen.queryByTestId('central-status-banner')).not.toBeInTheDocument();
      expect(screen.queryByTestId('module-incompatible-banner-ride-std')).not.toBeInTheDocument();
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

      const headerEl = screen.getByTestId('central-header');
      expect(headerEl.className).not.toMatch(/glass-pane|glass-mosaic|shadow-/);
      expect(headerEl).toHaveTextContent('本机');
      expect(headerEl).not.toHaveTextContent('需要更新');

      const extensionsCard = screen.getByTestId('central-extensions-card');
      expect(extensionsCard.className).toContain('glass-pane-card');
      expect(extensionsCard.contains(screen.getByTestId('central-extensions-header'))).toBe(true);
      expect(extensionsCard).toHaveTextContent('模块1');

      const rideStdRow = screen.getByTestId('central-module-row-ride-std');
      expect(extensionsCard.contains(rideStdRow)).toBe(true);
      expect(rideStdRow).toHaveTextContent('不兼容');
      expect(rideStdRow).not.toHaveTextContent('运行中');
      expect(rideStdRow).not.toHaveTextContent('当前 Central 上的 ride-std 版本与 Peer 不兼容');

      const incompatibleBtn = screen.getByTestId('module-incompatible-btn-ride-std');
      const actionsWrapper = incompatibleBtn.parentElement!;
      expect(incompatibleBtn).toHaveAccessibleName('查看 ride-std 不兼容详情');
      expect(incompatibleBtn.className).toContain('ride-pressable');
      expect(incompatibleBtn.className).not.toContain('hover:bg-amber-500/12');
      expect(incompatibleBtn.className).toContain('pointer-events-auto');
      expect(actionsWrapper.className).toContain('pointer-events-none');
      expect(actionsWrapper.className).toContain('z-10');
      expect(screen.getByTestId('central-module-toggle-ride-std').contains(incompatibleBtn)).toBe(false);

      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();

      // Clicking the interactive amber Incompatible button opens the Stained Glass Dialog without drilling into Module Detail
      await user.click(incompatibleBtn);
      expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
      const dialog = await screen.findByRole('dialog');
      const dialogSurface = dialog.querySelector('[data-slot="dialog-motion"]') as HTMLElement;
      expect(dialogSurface.className).toContain('glass-pane-overlay');
      expect(dialog).toHaveTextContent('ride-std 版本不兼容');
      expect(dialog).toHaveTextContent('当前 Central 上的 ride-std 版本与 Peer 不兼容');

      // Technical detail is collapsed until "技术详情" toggle is clicked inside the dialog
      expect(screen.queryByTestId('central-sync-detail')).not.toBeInTheDocument();
      await user.click(within(dialog).getByTestId('central-details-toggle'));
      await waitFor(() => {
        expect(screen.getByTestId('central-sync-detail')).toHaveTextContent(
          'peer module ABI mismatch: host expects 0.1.0',
        );
      });

      // Ambient backdrop remains an isolated empty sibling layer
      const canvas = container.querySelector('.ride-ambient-canvas');
      expect(canvas).not.toBeNull();
      expect(canvas).toHaveAttribute('aria-hidden', 'true');
      expect(canvas?.contains(screen.getByTestId('central-screen'))).toBe(false);

      const upgradeBtn = within(dialog).getByTestId('central-open-candidates-upgrade-btn');
      const retrySyncBtn = within(dialog).getByRole('button', { name: '重试同步' });
      const backBtn = screen.getByTestId('central-back-btn');
      const settingsBtn = screen.getByTestId('central-settings-btn');

      expect(upgradeBtn).toHaveTextContent('前往模块商店升级');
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
        expect(syncModules).toHaveBeenCalledTimes(1);
        expect(screen.getByTestId('central-sync-detail')).toHaveTextContent(
          'peer module ABI mismatch (retry)',
        );
      });

      // Clicking Store upgrade closes the dialog and drills into /central/candidates
      await user.click(upgradeBtn);
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
        expect(screen.getByTestId('candidates-view')).toBeInTheDocument();
      });
      // Floating bottom-right app settings button stays hidden on the store view so it never overlaps the sticky batch-install bar
      expect(screen.queryByTestId('central-settings-btn')).not.toBeInTheDocument();

      await user.click(screen.getByTestId('candidates-back-btn'));
      await waitFor(() => {
        expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      });

      await user.click(screen.getByTestId('central-settings-btn'));
      await waitFor(() => {
        expect(screen.getByTestId('settings-theme-dark')).toBeInTheDocument();
      });
      await user.click(screen.getByTestId('settings-theme-dark'));
      expect(bridge.statePatch).toHaveBeenCalledWith({ theme: 'dark' });
      await user.keyboard('{Escape}');

      // Drilling into ride-std module detail still works cleanly without opening the incompatibility dialog
      await user.click(screen.getByTestId('central-module-toggle-ride-std'));
      await waitFor(() => {
        expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
      });
      expect(screen.getByTestId('module-detail-view')).toHaveTextContent('0.0.9');
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    } finally {
      styleEl.remove();
    }
  });

  it('contains zero hardcoded ride-std strings across Central UI sources and i18n dictionaries', () => {
    const shellSrc = path.resolve(import.meta.dirname, '..');
    for (const rel of [
      'screens/CentralScreen.tsx',
      'screens/central/CentralExtensionsSection.tsx',
      'screens/central/CentralStatusStrip.tsx',
      'components/ModuleManagement.tsx',
      'components/ModuleDialogs.tsx',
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
      let centrals = [{ url: 'https://studio-m4.local', token: '', last_used: '2026-12-08T00:00:00Z' }];
      let current = '';
      const bridge = makeBridge({
        stateLoad: vi.fn().mockResolvedValue({ theme: 'system', locale: 'zh' }),
        centralsLoad: vi.fn().mockImplementation(async () => ({
          centrals,
          current,
          token: '',
        })),
        centralForget: vi.fn().mockImplementation(async (targetUrl: string) => {
          centrals = centrals.filter((d) => d.url !== targetUrl);
          if (current === targetUrl) current = '';
          return centrals;
        }),
        centralSwitch: vi.fn().mockImplementation(async (targetUrl: string) => {
          current = targetUrl;
          return {
            ready: true,
            connection_ready: true,
            ui_module_count: 1,
            url: targetUrl || 'http://127.0.0.1:17433',
            module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
          };
        }),
      });

      render(<App bridge={bridge} />);

      await waitFor(() => {
        expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
      });
      expect(screen.queryByTestId('central-sidebar')).not.toBeInTheDocument();
      expect(screen.getByTestId('central-item-https://studio-m4.local')).toBeInTheDocument();
      expect(screen.getByTestId('central-settings-btn')).toBeInTheDocument();

      // Clicking trash button forgets server without triggering centralSwitch
      await user.click(screen.getByTestId('central-forget-item-https://studio-m4.local'));
      await waitFor(() => {
        expect(bridge.centralForget).toHaveBeenCalledWith('https://studio-m4.local');
        expect(screen.queryByTestId('central-item-https://studio-m4.local')).not.toBeInTheDocument();
      });
      expect(bridge.centralSwitch).not.toHaveBeenCalled();

      // Clicking first row "添加服务器" reveals inline add-server form inside the server list card
      await user.click(screen.getByTestId('central-add-connection-btn'));
      await waitFor(() => {
        expect(screen.getByTestId('central-add-form')).toBeInTheDocument();
      });
      expect(screen.getByTestId('central-server-card').contains(screen.getByTestId('central-add-form'))).toBe(
        true,
      );

      await user.type(screen.getByTestId('central-add-url-input'), 'https://mac-mini.local');
      await user.click(screen.getByTestId('central-add-submit-btn'));
      await waitFor(() => {
        expect(bridge.centralSwitch).toHaveBeenCalledWith('https://mac-mini.local', null);
        expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      });

      const forgetBtn = screen.getByTestId('central-forget-btn');
      expect(forgetBtn).toHaveAttribute('data-variant', 'destructive');
      expect(screen.getByTestId('central-header').contains(forgetBtn)).toBe(false);
      expect(
        screen.getByTestId('central-extensions-card').compareDocumentPosition(forgetBtn) &
          Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();

      await user.click(forgetBtn);
      await waitFor(() => {
        expect(bridge.centralForget).toHaveBeenCalledWith('https://mac-mini.local');
        expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
      });
    } finally {
      window.innerWidth = prevWidth;
      act(() => {
        window.dispatchEvent(new Event('resize'));
      });
    }
  });

  it('includes Tauri window drag permissions and restricts data-tauri-drag-region strictly to the top titlebar strip in Tier-1 Central list & detail', async () => {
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
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    // Tier-1 list view: ONLY the dedicated overlaid h-9 top drag strip has data-tauri-drag-region
    const topStrip = screen.getByTestId('central-drag-region');
    expect(topStrip).toHaveAttribute('data-tauri-drag-region');
    expect(topStrip.className).toContain('fixed');
    expect(topStrip.className).toContain('inset-x-0');
    expect(topStrip.className).toContain('top-0');
    expect(topStrip.className).toContain('z-[200]');
    expect(topStrip.className).toContain('h-10');
    expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);

    // Main frame, canvas, list view, and interactive controls MUST NOT have data-tauri-drag-region
    const canvas = container.querySelector('.ride-ambient-canvas');
    expect(canvas).not.toBeNull();
    expect(canvas).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('central-screen')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('central-list-view')).not.toHaveAttribute('data-tauri-drag-region');
    const localRow = screen.getByTestId('central-item-__local__');
    expect(localRow).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('central-add-connection-btn')).not.toHaveAttribute(
      'data-tauri-drag-region',
    );
    expect(screen.getByTestId('central-settings-btn')).not.toHaveAttribute(
      'data-tauri-drag-region',
    );

    // Drill into detail view: still ONLY the top h-9 strip has data-tauri-drag-region, and detail view clears it safely
    await user.click(localRow);
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('central-drag-region')).toHaveAttribute('data-tauri-drag-region');
    expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
    const detailView = screen.getByTestId('central-detail-view');
    expect(detailView).not.toHaveAttribute('data-tauri-drag-region');
    expect(detailView.className).toContain('pt-12');
    expect(screen.getByTestId('central-header')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('central-back-btn')).not.toHaveAttribute('data-tauri-drag-region');

    await user.click(screen.getByTestId('central-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
  });

  it('keeps active/embedded server row resting background uniform without permanent highlight tint while preserving status indicator', async () => {
    await i18n.changeLanguage('zh');
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({
        centrals: [{ url: 'http://203.0.113.10:17433', token: '', last_used: '2026-12-08T00:00:00Z' }],
        current: '',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: {
          phase: 'error',
          message: 'peer module ABI mismatch',
        },
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    const addBtn = screen.getByTestId('central-add-connection-btn');
    const localBtn = screen.getByTestId('central-item-__local__');
    const localRow = localBtn.parentElement!;
    const remoteBtn = screen.getByTestId('central-item-http://203.0.113.10:17433');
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
    const centralSwitch = vi
      .fn()
      .mockRejectedValueOnce({ code: 'transport', message: 'connection refused' })
      .mockResolvedValueOnce({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'https://studio.local',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      });
    const bridge = makeBridge({ centralSwitch });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    const addBtn = screen.getByTestId('central-add-connection-btn');
    expect(addBtn).toHaveAttribute('aria-expanded', 'false');
    expect(screen.queryByTestId('central-add-form')).not.toBeInTheDocument();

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

    const form = await screen.findByTestId('central-add-form');
    const disclosureWrapper = form.parentElement!;
    expect(disclosureWrapper.className).toContain('overflow-hidden');
    expect(screen.getByTestId('central-server-card').contains(disclosureWrapper)).toBe(true);

    const urlInput = screen.getByTestId('central-add-url-input');
    await waitFor(() => {
      expect(urlInput).toHaveFocus();
    });

    // Failed connection displays animated error line inside the form and clears cleanly when editing URL
    await user.type(urlInput, 'https://bad-host.local');
    await user.click(screen.getByTestId('central-add-submit-btn'));
    await waitFor(() => {
      const errorEl = screen.getByTestId('central-add-error');
      expect(errorEl).toBeInTheDocument();
      expect(errorEl.className).toContain('overflow-hidden');
      expect(errorEl).toHaveTextContent('The Central could not be reached.');
    });
    expect(urlInput).toHaveAttribute('aria-invalid', 'true');

    await user.clear(urlInput);
    await waitFor(() => {
      expect(screen.queryByTestId('central-add-error')).not.toBeInTheDocument();
    });

    // Cancel collapses form cleanly and resets aria-expanded + icon rotations
    await user.click(screen.getByTestId('central-add-cancel-btn'));
    expect(addBtn).toHaveAttribute('aria-expanded', 'false');
    expect(plusIcon.getAttribute('class')).not.toContain('rotate-45');
    expect(chevronIcon.getAttribute('class')).not.toContain('rotate-90');
    await waitFor(() => {
      expect(screen.queryByTestId('central-add-form')).not.toBeInTheDocument();
    });

    // Reopen, verify Escape closes, then reopen and submit valid URL into Detail view
    await user.click(addBtn);
    await waitFor(() => {
      expect(screen.getByTestId('central-add-url-input')).toHaveFocus();
    });
    await user.keyboard('{Escape}');
    expect(addBtn).toHaveAttribute('aria-expanded', 'false');
    await waitFor(() => {
      expect(screen.queryByTestId('central-add-form')).not.toBeInTheDocument();
    });

    await user.click(addBtn);
    await waitFor(() => {
      expect(screen.getByTestId('central-add-url-input')).toHaveFocus();
    });
    await user.type(screen.getByTestId('central-add-url-input'), 'https://studio.local');
    await user.click(screen.getByTestId('central-add-submit-btn'));
    await waitFor(() => {
      expect(centralSwitch).toHaveBeenLastCalledWith('https://studio.local', null);
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
  });

  it('stays on the Central detail page with no routes and installs a module from there via InspectRemote + approval until entry is enabled', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const installedUiModules: SyncedUiModule[] = [
      {
        id: 'ghcr.io/example/starter-chat',
        storage_key: 'starter-chat',
        version: '0.1.0',
        origin_url: 'http://starter-chat.localhost:41000',
        host_role: 'peer',
      },
    ];
    let currentUiModules: typeof installedUiModules = [];
    const moduleInspectRemote = vi.fn().mockResolvedValue({
      id: 'ghcr.io/example/starter-pack',
      version: '0.1.0',
      protocol: '0.1.2',
      reference: 'ghcr.io/example/starter-pack:protocol-0.1.2',
      digest: 'sha256:1234',
      config_digest: 'sha256:5678',
      permissions: ['kernel/host/fs'],
      total_layer_bytes: 2048,
      missing_layer_bytes: 1024,
      layer_count: 2,
      missing_layer_count: 1,
    });
    const moduleInstallUrl = vi.fn().mockImplementation(async () => {
      currentUiModules = installedUiModules;
      emitFrame?.({
        type: 'modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_modules: ['ghcr.io/example/starter-chat'],
          ui_modules: installedUiModules,
        },
      });
      return { id: 'ghcr.io/example/starter-pack', version: '0.1.0', enabled: true, pending: [] };
    });
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'system', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
      }),
      uiModulesList: vi.fn().mockImplementation(async () => currentUiModules),
      moduleInspectRemote,
      moduleInstallUrl,
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        emitFrame = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('central-entries-empty')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('central-install-toggle-btn'));
    await user.type(
      screen.getByTestId('central-module-install-input'),
      'ghcr.io/example/starter-pack',
    );
    await user.click(screen.getByTestId('module-install-url-btn'));

    await waitFor(() => {
      expect(moduleInspectRemote).toHaveBeenCalledWith('ghcr.io/example/starter-pack');
      expect(screen.getByRole('dialog')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: '审批并启用' }));

    await waitFor(() => {
      expect(moduleInstallUrl).toHaveBeenCalledWith('ghcr.io/example/starter-pack', ['kernel/host/fs']);
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });

    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-starter-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
    });
  });

  it('recognizes owner/repo and github:owner/repo shorthands in looksLikeOciSpec consistently with backend is_oci_spec', () => {
    expect(looksLikeOciSpec('ghcr.io/sheason2019/ride-std')).toBe(true);
    expect(looksLikeOciSpec('oci://localhost:5000/org/module:v1')).toBe(true);
    expect(looksLikeOciSpec('owner/repo')).toBe(true);
    expect(looksLikeOciSpec('owner/repo@v0.1.0')).toBe(true);
    expect(looksLikeOciSpec('github:owner/repo')).toBe(true);
    expect(looksLikeOciSpec('github.com/owner/repo@v0.1.0')).toBe(true);
    expect(looksLikeOciSpec('./dist/module.oci.tar')).toBe(false);
    expect(looksLikeOciSpec('https://example.com/module.zip')).toBe(false);
    expect(looksLikeOciSpec('/tmp/module.oci')).toBe(false);
  });

  it('paints the connect dialog primary action as solid primary', async () => {
    await i18n.changeLanguage('en');
    render(
      <CentralConnectDialog
        open
        initialUrl="https://remote.example"
        initialFailure={null}
        onOpenChange={vi.fn()}
        onConnect={vi.fn().mockResolvedValue(null)}
      />,
    );

    const connectBtn = await screen.findByTestId('central-dialog-connect-btn');
    const classes = connectBtn.className.split(/\s+/);
    expect(classes).toContain('bg-primary');
    expect(classes).toContain('text-primary-foreground');
    expect(classes).not.toContain('bg-primary/10');
  });

  it('shows only explicit modules on Central detail and flattens deduplicated dependencies in Module detail', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const chatId = 'ghcr.io/sheason2019/ride-std/ride-std-chat';
    const peerId = 'ghcr.io/sheason2019/ride-std/ride-std-peer';
    const agentId = 'ghcr.io/sheason2019/ride-std/ride-std-agent';
    const optionalPkg = 'ghcr.io/sheason2019/ride-std/ride-std-optional';

    const modules: ModuleView[] = [
      {
        id: chatId,
        storage_key: 'ride-std-chat',
        version: '0.1.2',
        enabled: true,
        explicit: true,
        dependencies: [{ package: peerId, version: '0.1.0' }],
        defined_permissions: [],
        required_permissions: [],
        pending_permissions: [],
        essential: false,
        order: 0,
        source: null,
        installed_at: '2026-12-17T00:00:00Z',
        last_error: null,
      },
      {
        id: peerId,
        storage_key: 'ride-std-peer',
        version: '0.1.2',
        enabled: true,
        explicit: false,
        dependencies: [
          { package: agentId, version: '0.1.0' },
          { package: optionalPkg, version: '0.1.0', optional: true },
        ],
        defined_permissions: [],
        required_permissions: [],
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
        dependencies: [],
        defined_permissions: [],
        required_permissions: [],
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
        module_sync: { phase: 'ready', module_count: 3, ui_module_count: 1 },
      }),
      modulesList: vi.fn().mockResolvedValue(modules),
      uiModulesList: vi.fn().mockResolvedValue(sampleRideStdUiModules),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    // Only explicitly installed modules appear on Central detail, without noisy hidden-dep counters
    expect(screen.getByTestId(`central-module-row-${chatId}`)).toBeInTheDocument();
    expect(screen.queryByTestId(`central-module-row-${peerId}`)).not.toBeInTheDocument();
    expect(screen.queryByTestId(`central-module-row-${agentId}`)).not.toBeInTheDocument();
    expect(screen.getByTestId('central-extensions-header')).not.toHaveTextContent('+2 deps');

    // Drill into explicit root module's detail page
    await user.click(screen.getByTestId(`central-module-toggle-${chatId}`));
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });

    const chatHeader = screen.getByTestId('module-detail-header');
    const chatBackBtn = screen.getByTestId('module-detail-back-btn');
    const chatMeta = screen.getByTestId('module-detail-meta');
    const chatPrimaryBtn = screen.getByTestId('module-primary-action-btn');
    const actionsSection = screen.getByTestId('module-detail-actions');
    expect(chatHeader.className).toContain('items-center');
    expect(chatHeader.children[0]).toBe(chatBackBtn);
    expect(chatHeader.children[1].contains(chatMeta)).toBe(true);
    expect(chatHeader).toHaveTextContent(chatId);
    expect(chatMeta).toHaveTextContent('0.1.2');
    expect(actionsSection.contains(chatPrimaryBtn)).toBe(true);
    expect(screen.getByTestId('module-detail-card')).not.toHaveTextContent('Explicit');

    // Flat deduplicated dependency list renders direct, transitive, and missing optional nodes without drill-down
    const depsTree = screen.getByTestId('module-deps-tree');
    const peerItem = within(depsTree).getByTestId(`module-dep-item-${peerId}`);
    const agentItem = within(depsTree).getByTestId(`module-dep-item-${agentId}`);
    expect(peerItem).toHaveTextContent('0.1.2');
    expect(peerItem).not.toHaveTextContent('0.1.0');
    expect(agentItem).toHaveTextContent('0.1.2');
    expect(agentItem.tagName).toBe('DIV');
    const missingOpt = within(depsTree).getByTestId(`module-dep-missing-${optionalPkg}`);
    expect(missingOpt).toHaveTextContent('Optional (not installed)');

    // Stepping back returns directly to central detail cleanly
    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('module-detail-view')).not.toBeInTheDocument();
    });
  });

  it('tracks live presence concurrently across local and all saved remote centrals on the list view', async () => {
    await i18n.changeLanguage('zh');
    let emitStatuses: ((statuses: CentralStatusMap) => void) | null = null;
    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
      centralsLoad: vi.fn().mockResolvedValue({
        centrals: [
          { url: 'http://active.local:17433', token: '', last_used: '2026-12-09T00:00:00Z' },
          { url: 'http://peer-online.local:17433', token: '', last_used: '2026-12-09T00:00:00Z' },
          { url: 'http://needs-auth.local:17433', token: '', last_used: '2026-12-09T00:00:00Z' },
          { url: 'http://offline.local:17433', token: '', last_used: '2026-12-09T00:00:00Z' },
        ],
        current: 'http://active.local:17433',
        token: '',
      }),
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://active.local:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
      }),
      subscribeCentralStatuses: vi.fn().mockImplementation(async (cb) => {
        emitStatuses = cb;
        cb({
          __local__: 'online',
          'http://active.local:17433': 'online',
          'http://peer-online.local:17433': 'online',
          'http://needs-auth.local:17433': 'auth_required',
          'http://offline.local:17433': 'offline',
        });
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
      expect(screen.getByTestId('central-item-__local__')).toHaveTextContent('在线');
      expect(screen.getByTestId('central-item-http://active.local:17433')).toHaveTextContent('已就绪');
      expect(screen.getByTestId('central-item-http://peer-online.local:17433')).toHaveTextContent('在线');
      expect(screen.getByTestId('central-item-http://needs-auth.local:17433')).toHaveTextContent('需鉴权');
      expect(screen.getByTestId('central-item-http://offline.local:17433')).toHaveTextContent('离线');
    });

    expect(screen.getByTestId('central-item-__local__').querySelector('.bg-emerald-500')).not.toBeNull();
    expect(screen.getByTestId('central-item-http://peer-online.local:17433').querySelector('.bg-emerald-500')).not.toBeNull();
    expect(screen.getByTestId('central-item-http://needs-auth.local:17433').querySelector('.bg-amber-500')).not.toBeNull();
    expect(screen.getByTestId('central-item-http://offline.local:17433').querySelector('.bg-slate-400')).not.toBeNull();

    // Reactively update when offline server comes online
    act(() => {
      emitStatuses?.({
        __local__: 'online',
        'http://active.local:17433': 'online',
        'http://peer-online.local:17433': 'online',
        'http://needs-auth.local:17433': 'auth_required',
        'http://offline.local:17433': 'online',
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('central-item-http://offline.local:17433')).toHaveTextContent('在线');
      expect(screen.getByTestId('central-item-http://offline.local:17433').querySelector('.bg-emerald-500')).not.toBeNull();
    });
  });
});
