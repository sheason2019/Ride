import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router';
import { ToastProvider, TooltipProvider } from '@ride/ui';
import '../i18n';
import i18n from '../i18n';
import { CentralAppSettingsButton } from '../components/CentralAppSettingsButton';
import { CentralScreen } from '../screens/CentralScreen';
import { ResourceMonitorView } from '../screens/central/ResourceMonitorView';
import type { HostBridge } from '../state/hostBridge';
import type { ClusterResourceSnapshot, ModuleResourceStats } from '../state/hostTypes';

function makeStats(overrides: Partial<ModuleResourceStats> = {}): ModuleResourceStats {
  return {
    id: 'ghcr.io/acme/demo',
    active: true,
    uptime_ms: 15_000,
    wasm_memory_bytes: 4 * 1024 * 1024,
    wasm_memory_peak_bytes: 6 * 1024 * 1024,
    wasm_table_elements: 128,
    memory_grow_failures: 0,
    cpu_time_us: 12_500,
    poll_count: 42,
    max_poll_us: 1_200,
    bus_rx_msgs: 10,
    bus_rx_bytes: 4096,
    bus_tx_msgs: 8,
    bus_tx_bytes: 2048,
    active_deliveries: 1,
    active_subscriptions: 2,
    http_in_requests: 3,
    http_out_requests: 1,
    sqlite_open_conns: 1,
    sqlite_queries: 14,
    sqlite_time_us: 3_500,
    sqlite_cache_bytes: 65_536,
    process_spawns: 2,
    process_active: 1,
    process_stdio_bytes: 1024,
    sandbox_disk_bytes: 2 * 1024 * 1024,
    code_disk_bytes: 1024 * 1024,
    ...overrides,
  };
}

function makeBaseBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: async () => ({ theme: 'system', locale: 'zh' }),
    statePatch: async (p) => p,
    centralsLoad: async () => ({ centrals: [], current: '', token: '' }),
    bootStatus: async () => ({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0 },
    }),
    centralSwitch: async (url) => ({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url,
      module_sync: { phase: 'ready', module_count: 0 },
    }),
    centralForget: async () => [],
    moduleInstallUrl: async (id) => ({ id, version: '0.1.0', enabled: true, pending: [] }),
    moduleInstallBytes: async () => ({ id: 'x', version: '0.1.0', enabled: true, pending: [] }),
    moduleSetEnabled: async (id, enabled) => ({ id, version: '0.1.0', enabled, pending: [] }),
    modulesList: async () => [],
    syncModules: async () => ({ phase: 'ready', module_count: 0 }),
    subscribeHostEvents: async () => {},
    pickModuleArchive: async () => null,
    ...overrides,
  };
}

describe('Settings popover ghost entries & unified ResourceMonitorView dashboard', () => {
  it('places ghost Resource Monitor button above ghost About button in Settings popover', async () => {
    await i18n.changeLanguage('zh');
    const onOpenResources = vi.fn();
    const onOpenAbout = vi.fn();

    render(
      <TooltipProvider>
        <CentralAppSettingsButton
          theme="system"
          locale="zh"
          onChangeTheme={() => {}}
          onChangeLocale={() => {}}
          onOpenResources={onOpenResources}
          onOpenAbout={onOpenAbout}
        />
      </TooltipProvider>,
    );

    fireEvent.click(screen.getByTestId('central-settings-btn'));
    const resBtn = await screen.findByTestId('settings-open-resources-btn');
    const aboutBtn = screen.getByTestId('settings-open-about-btn');

    expect(resBtn).toHaveAttribute('data-variant', 'ghost');
    expect(aboutBtn).toHaveAttribute('data-variant', 'ghost');
    expect(
      resBtn.compareDocumentPosition(aboutBtn) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    fireEvent.click(resBtn);
    expect(onOpenResources).toHaveBeenCalledTimes(1);
  });

  it('separates total Ride usage (Shell + Host + Modules) from module breakdown, layers modules on toggle, and switches targets', async () => {
    await i18n.changeLanguage('zh');
    const listeners: Array<{
      targetUrl: string | null;
      cb: (snap: ClusterResourceSnapshot) => void;
    }> = [];
    let nextStreamId = 1;
    const subscribeResourceStats = vi.fn(
      async (targetUrl: string | null, cb: (snap: ClusterResourceSnapshot) => void) => {
        listeners.push({ targetUrl, cb });
        return nextStreamId++;
      },
    );
    const unsubscribeResourceStats = vi.fn(async (_streamId?: number) => {});
    const bridge = makeBaseBridge({ subscribeResourceStats, unsubscribeResourceStats });

    const { unmount } = render(
      <TooltipProvider>
        <ResourceMonitorView
          bridge={bridge}
          drillDirection={1}
          centrals={[{ url: 'https://remote.example:17433', token: 'tok', last_used: '' }]}
          centralStatuses={{
            'https://remote.example:17433': 'online',
          }}
          activeRemoteUrl=""
          onBack={() => {}}
        />
      </TooltipProvider>,
    );

    await waitFor(() => expect(subscribeResourceStats).toHaveBeenCalledTimes(1));
    expect(subscribeResourceStats).toHaveBeenLastCalledWith(null, expect.any(Function));

    act(() => {
      listeners[0].cb({
        is_remote: false,
        central_url: 'http://127.0.0.1:17433',
        captured_at_ms: 1_000,
        central: {
          role: 'central',
          captured_at_ms: 1_000,
          process: {
            pid: 9001,
            memory_bytes: 100 * 1024 * 1024,
            memory_peak_bytes: 120 * 1024 * 1024,
            cpu_time_us: 100_000,
            thread_count: 12,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
          },
          modules: [
            makeStats({
              id: 'ghcr.io/acme/agent',
              wasm_memory_bytes: 8 * 1024 * 1024,
              cpu_time_us: 10_000,
              bus_rx_bytes: 1_000,
              bus_tx_bytes: 1_000,
              sandbox_disk_bytes: 4 * 1024 * 1024,
              code_disk_bytes: 2 * 1024 * 1024,
            }),
          ],
        },
        local: {
          role: 'peer',
          captured_at_ms: 1_000,
          process: {
            pid: 4242,
            memory_bytes: 100 * 1024 * 1024,
            memory_peak_bytes: 110 * 1024 * 1024,
            cpu_time_us: 50_000,
            thread_count: 16,
            shell_memory_bytes: 300 * 1024 * 1024,
            shell_cpu_time_us: 80_000,
            shell_process_count: 3,
          },
          modules: [
            makeStats({
              id: 'ghcr.io/acme/chat',
              wasm_memory_bytes: 2 * 1024 * 1024,
              cpu_time_us: 5_000,
              bus_rx_bytes: 500,
              bus_tx_bytes: 500,
              sandbox_disk_bytes: 1024 * 1024,
              code_disk_bytes: 1024 * 1024,
            }),
          ],
        },
      });
    });

    // Total Ride usage card shows full OS memory (100 MiB host + 300 MiB WebView = 400 MiB)
    // distinctly from module-only memory (2.00 MiB).
    expect(screen.getByTestId('resource-total-card')).toBeInTheDocument();
    expect(screen.getByTestId('resource-modules-card')).toBeInTheDocument();
    expect(screen.getByTestId('resource-total-memory')).toHaveTextContent('400 MiB');
    expect(screen.getByTestId('resource-total-memory')).toHaveTextContent('300 MiB');
    expect(screen.getByTestId('resource-total-memory')).toHaveTextContent('98.0 MiB');
    expect(screen.getByTestId('resource-total-chart-memory-layer-shell')).toBeInTheDocument();
    expect(screen.getByTestId('resource-total-chart-memory-layer-host')).toBeInTheDocument();
    expect(screen.getByTestId('resource-total-chart-memory-layer-wasm')).toBeInTheDocument();

    // Module detail card defaults to Peer's WASM modules unlayered.
    expect(screen.getByTestId('resource-kpi-memory')).toHaveTextContent('2.00 MiB');
    expect(screen.getByTestId('resource-chart-memory')).toHaveAttribute('data-layered', 'false');
    expect(screen.getByTestId('resource-chart-disk')).toHaveAttribute('data-layered', 'false');
    expect(screen.queryByTestId('resource-filter-all')).toBeNull();

    act(() => {
      listeners[0].cb({
        is_remote: false,
        central_url: 'http://127.0.0.1:17433',
        captured_at_ms: 1_500,
        central: {
          role: 'central',
          captured_at_ms: 1_500,
          process: {
            pid: 9001,
            memory_bytes: 100 * 1024 * 1024,
            memory_peak_bytes: 120 * 1024 * 1024,
            cpu_time_us: 175_000, // +75ms over 500ms = 15.0%
            thread_count: 12,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
          },
          modules: [
            makeStats({
              id: 'ghcr.io/acme/agent',
              wasm_memory_bytes: 8 * 1024 * 1024,
              cpu_time_us: 60_000, // +50ms over 500ms = 10.0%
              bus_rx_bytes: 5_096,
              bus_tx_bytes: 1_000, // +4096B over 0.5s = 8.00 KiB/s
              sandbox_disk_bytes: 4 * 1024 * 1024,
              code_disk_bytes: 2 * 1024 * 1024,
            }),
          ],
        },
        local: {
          role: 'peer',
          captured_at_ms: 1_500,
          process: {
            pid: 4242,
            memory_bytes: 100 * 1024 * 1024,
            memory_peak_bytes: 110 * 1024 * 1024,
            cpu_time_us: 100_000, // +50ms host = 10.0%
            thread_count: 16,
            shell_memory_bytes: 300 * 1024 * 1024,
            shell_cpu_time_us: 155_000, // +75ms shell = 15.0% -> total 25.0%
            shell_process_count: 3,
          },
          modules: [
            makeStats({
              id: 'ghcr.io/acme/chat',
              wasm_memory_bytes: 2 * 1024 * 1024,
              cpu_time_us: 25_000, // +20ms over 500ms = 4.0%
              bus_rx_bytes: 2_548,
              bus_tx_bytes: 500, // +2048B over 0.5s = 4.00 KiB/s
              sandbox_disk_bytes: 1024 * 1024,
              code_disk_bytes: 1024 * 1024,
            }),
          ],
        },
      });
    });

    expect(screen.getByTestId('resource-total-cpu')).toHaveTextContent('25.0%');
    expect(screen.getByTestId('resource-kpi-cpu')).toHaveTextContent('4.0%');
    expect(screen.getByTestId('resource-kpi-bus')).toHaveTextContent('4.00 KiB/s');

    // Toggle "Layer by module" switch -> layers only Peer's modules on default Peer view.
    expect(screen.queryByTestId('resource-layer-legend')).toBeNull();
    fireEvent.click(screen.getByTestId('resource-layer-switch'));
    expect(screen.getByTestId('resource-chart-memory')).toHaveAttribute('data-layered', 'true');
    expect(screen.getByTestId('resource-layer-legend')).toBeInTheDocument();
    expect(
      screen.getByTestId('resource-chart-memory-layer-ghcr.io/acme/chat'),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId('resource-chart-memory-layer-ghcr.io/acme/agent'),
    ).toBeNull();
    expect(screen.getByTestId('resource-disk-layer-ghcr.io/acme/chat')).toBeInTheDocument();

    // Switch local role to Central -> shows Central's host process total (100 MiB, 15.0%, no shell layer)
    // and Central's module layers.
    fireEvent.click(screen.getByTestId('resource-filter-central'));
    expect(screen.getByTestId('resource-total-memory')).toHaveTextContent('100 MiB');
    expect(screen.getByTestId('resource-total-cpu')).toHaveTextContent('15.0%');
    expect(screen.queryByTestId('resource-total-chart-memory-layer-shell')).toBeNull();
    expect(screen.getByTestId('resource-kpi-memory')).toHaveTextContent('8.00 MiB');
    expect(screen.getByTestId('resource-kpi-cpu')).toHaveTextContent('10.0%');
    expect(screen.getByTestId('resource-kpi-bus')).toHaveTextContent('8.00 KiB/s');
    expect(
      screen.getByTestId('resource-chart-memory-layer-ghcr.io/acme/agent'),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId('resource-chart-memory-layer-ghcr.io/acme/chat'),
    ).toBeNull();

    // Switch target machine to saved remote machine -> displays remote Central directly.
    fireEvent.click(screen.getByTestId('resource-machine-tab-https://remote.example:17433'));
    await waitFor(() => expect(subscribeResourceStats).toHaveBeenCalledTimes(2));
    expect(subscribeResourceStats).toHaveBeenLastCalledWith(
      'https://remote.example:17433',
      expect.any(Function),
    );
    act(() => {
      listeners[1].cb({
        is_remote: true,
        central_url: 'https://remote.example:17433',
        captured_at_ms: 2_000,
        central: {
          role: 'central',
          captured_at_ms: 2_000,
          process: {
            pid: 777,
            memory_bytes: 160 * 1024 * 1024,
            memory_peak_bytes: 180 * 1024 * 1024,
            cpu_time_us: 20_000,
            thread_count: 8,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
          },
          modules: [
            makeStats({
              id: 'ghcr.io/acme/remote-agent',
              wasm_memory_bytes: 12 * 1024 * 1024,
            }),
          ],
        },
        local: { role: 'peer', captured_at_ms: 2_000, modules: [] },
      });
    });
    expect(screen.getByTestId('resource-total-memory')).toHaveTextContent('160 MiB');
    expect(screen.getByTestId('resource-kpi-memory')).toHaveTextContent('12.0 MiB');
    expect(screen.queryByTestId('resource-filter-local')).toBeNull();

    // No live badge or pause button clutter; unmount cleans up live stream.
    expect(screen.queryByTestId('resource-live-indicator')).toBeNull();
    expect(screen.queryByTestId('resource-pause-toggle-btn')).toBeNull();
    unmount();
    expect(unsubscribeResourceStats).toHaveBeenCalledWith(1);
    expect(unsubscribeResourceStats).toHaveBeenCalledWith(2);
  });

  it('keys unsubscribeResourceStats by stream ID so rapid/in-flight switches never cancel the replacement stream', async () => {
    await i18n.changeLanguage('zh');
    let resolveFirst!: (id: number) => void;
    const secondListeners: Array<(snap: ClusterResourceSnapshot) => void> = [];
    const subscribeResourceStats = vi.fn(
      (targetUrl: string | null, cb: (snap: ClusterResourceSnapshot) => void) => {
        if (targetUrl === null) {
          return new Promise<number>((resolve) => {
            resolveFirst = resolve;
          });
        }
        secondListeners.push(cb);
        return Promise.resolve(2);
      },
    );
    const unsubscribeResourceStats = vi.fn(async (_streamId?: number) => {});
    const bridge = makeBaseBridge({ subscribeResourceStats, unsubscribeResourceStats });

    const { unmount } = render(
      <TooltipProvider>
        <ResourceMonitorView
          bridge={bridge}
          drillDirection={1}
          centrals={[{ url: 'https://remote.example:17433', token: 'tok', last_used: '' }]}
          centralStatuses={{ 'https://remote.example:17433': 'online' }}
          activeRemoteUrl=""
          onBack={() => {}}
        />
      </TooltipProvider>,
    );

    await waitFor(() => expect(subscribeResourceStats).toHaveBeenCalledTimes(1));
    // Switch target while the initial subscribe promise is still in flight.
    fireEvent.click(screen.getByTestId('resource-machine-tab-https://remote.example:17433'));
    await waitFor(() => expect(subscribeResourceStats).toHaveBeenCalledTimes(2));
    // Cleanup of the unresolved first subscribe must NOT call unkeyed unsubscribe.
    expect(unsubscribeResourceStats).not.toHaveBeenCalled();

    // Once the stale first subscribe resolves, only stream ID 1 is cancelled.
    await act(async () => {
      resolveFirst(1);
    });
    expect(unsubscribeResourceStats).toHaveBeenCalledTimes(1);
    expect(unsubscribeResourceStats).toHaveBeenLastCalledWith(1);

    // Stream 2 stays live and delivers updates.
    act(() => {
      secondListeners[0]({
        is_remote: true,
        central_url: 'https://remote.example:17433',
        captured_at_ms: 2_000,
        central: {
          role: 'central',
          captured_at_ms: 2_000,
          process: {
            pid: 777,
            memory_bytes: 160 * 1024 * 1024,
            memory_peak_bytes: 180 * 1024 * 1024,
            cpu_time_us: 20_000,
            thread_count: 8,
            shell_memory_bytes: 0,
            shell_cpu_time_us: 0,
            shell_process_count: 0,
          },
          modules: [makeStats({ id: 'ghcr.io/acme/remote-agent' })],
        },
        local: { role: 'peer', captured_at_ms: 2_000, modules: [] },
      });
    });
    expect(screen.getByTestId('resource-total-memory')).toHaveTextContent('160 MiB');

    unmount();
    expect(unsubscribeResourceStats).toHaveBeenLastCalledWith(2);
  });

  it('navigates from CentralScreen Settings popover to dedicated /central/resources page and back', async () => {
    await i18n.changeLanguage('zh');
    const bridge = makeBaseBridge({
      subscribeResourceStats: vi.fn(async (_target, cb) => {
        cb({
          is_remote: false,
          central_url: 'http://127.0.0.1:17433',
          captured_at_ms: 2_000,
          central: { role: 'central', captured_at_ms: 2_000, modules: [makeStats()] },
          local: { role: 'peer', captured_at_ms: 2_000, modules: [makeStats()] },
        });
        return 1;
      }),
      unsubscribeResourceStats: vi.fn(async (_streamId?: number) => {}),
    });

    render(
      <MemoryRouter initialEntries={['/central']}>
        <TooltipProvider>
          <ToastProvider>
            <CentralScreen
              bridge={bridge}
              booting={false}
              ready
              connectionReady
              url="http://127.0.0.1:17433"
              remoteUrl=""
              centrals={[]}
              modules={[]}
              entries={[]}
              moduleSync={{ phase: 'ready', module_count: 1 }}
              error={null}
              theme="system"
              locale="zh"
              onChangeTheme={() => {}}
              onChangeLocale={() => {}}
              onRetryBoot={async () => {}}
              onRetrySync={async () => {}}
              onSwitchCentral={async () => null}
              onForgetCentral={async () => {}}
              onRefreshModules={async () => {}}
              onOpenEntry={() => {}}
            />
          </ToastProvider>
        </TooltipProvider>
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByTestId('central-settings-btn'));
    fireEvent.click(await screen.findByTestId('settings-open-resources-btn'));
    expect(await screen.findByTestId('resource-monitor-view')).toBeInTheDocument();
    expect(screen.queryByTestId('central-settings-btn')).toBeNull();

    fireEvent.click(screen.getByTestId('resource-monitor-back-btn'));
    expect(await screen.findByTestId('central-list-view')).toBeInTheDocument();
  });
});
