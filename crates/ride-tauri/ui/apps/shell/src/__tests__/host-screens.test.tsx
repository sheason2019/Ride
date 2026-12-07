import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import { BundleSyncScreen } from '../screens/BundleSyncScreen';
import type { HostBridge } from '../state/hostBridge';
import type { HostEventFrame, PrefsSnapshot } from '@ride/sdk';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  const prefs: PrefsSnapshot = {
    sidebar: 'shown',
    sidebar_mode: '',
    theme: 'light',
    locale: 'en',
    daemons: [{ url: 'https://daemon.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
    current: '',
    token: '',
  };
  return {
    prefsLoad: vi.fn().mockResolvedValue(prefs),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      engine_ready: false,
      url: 'http://127.0.0.1:17433',
      selected: null,
      bundle_sync: { phase: 'ready', has_engine: false, module_count: 0 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      engine_ready: true,
      url: 'https://daemon.example',
      selected: null,
      bundle_sync: { phase: 'ready', has_engine: true, module_count: 2 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({
      name: 'ride-std',
      version: '0.1.0',
      enabled: false,
      pending: ['host_fs', 'host_net'],
    }),
    bundleInstallBytes: vi.fn().mockResolvedValue({
      name: 'local-std',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundleSetEnabled: vi.fn().mockResolvedValue({
      name: 'ride-std',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    bundlesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue(true),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleZip: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

describe('4 host bootstrap screens state flows', () => {
  it('shows BootScreen error on daemon boot failure and recovers on Retry', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bootStart = vi
      .fn()
      .mockRejectedValueOnce({ code: 'transport', message: 'connection refused' })
      .mockResolvedValueOnce({
        ready: true,
        engine_ready: false,
        url: 'http://127.0.0.1:17433',
        selected: null,
        bundle_sync: { phase: 'ready', has_engine: false, module_count: 0 },
      });
    const bridge = makeBridge({ bootStart });
    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('boot-screen')).toBeInTheDocument();
      expect(screen.getByText('The daemon could not start')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('button', { name: 'retry' }));
    await waitFor(() => {
      expect(screen.getByTestId('engine-bootstrap-screen')).toBeInTheDocument();
    });
  });

  it('transitions from EngineBootstrap install -> permission approval -> ready via DaemonManager', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeBridge({
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('engine-bootstrap-screen')).toBeInTheDocument();
    });

    const input = screen.getByLabelText('GitHub repo or bundle URL');
    await user.type(input, 'ride-org/ride-std');
    await user.click(screen.getByRole('button', { name: 'Install' }));

    await waitFor(() => {
      expect(screen.getByText('Approve ride-std')).toBeInTheDocument();
    });
    await user.click(screen.getByRole('button', { name: 'Approve and enable' }));
    expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('ride-std', true, ['host_fs', 'host_net']);

    // Simulate engine_ready arriving on host event stream
    act(() => {
      eventCb!({ type: 'engine_ready', data: true });
    });
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
    });

    // Open DaemonManager and switch daemon
    await user.click(screen.getByTestId('daemon-switch-btn'));
    await waitFor(() => {
      expect(screen.getByText('https://daemon.example')).toBeInTheDocument();
    });
    await user.click(screen.getByText('https://daemon.example'));
    expect(bridge.daemonSwitch).toHaveBeenCalledWith('https://daemon.example', null);
  });

  it('renders BundleSyncScreen downloading progress and error recovery actions', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const onRetry = vi.fn();
    const onBootstrap = vi.fn();
    const onDaemon = vi.fn();

    const { rerender } = render(
      <BundleSyncScreen
        state={{
          phase: 'downloading',
          completed: 1,
          total: 2,
          current: 'ride-std-client',
          bytes_done: 512,
          bytes_total: 1024,
        }}
        onRetrySync={onRetry}
        onOpenDaemonManager={onDaemon}
        onOpenBootstrap={onBootstrap}
      />,
    );
    expect(screen.getByText('Downloading ride-std-client (1/2)')).toBeInTheDocument();

    rerender(
      <BundleSyncScreen
        state={{ phase: 'error', message: 'HTTP 401 unauthorized' }}
        onRetrySync={onRetry}
        onOpenDaemonManager={onDaemon}
        onOpenBootstrap={onBootstrap}
      />,
    );
    expect(screen.getByRole('alert')).toHaveTextContent('HTTP 401 unauthorized');
    await user.click(screen.getByRole('button', { name: 'retry' }));
    await user.click(screen.getByRole('button', { name: 'Install bundle…' }));
    expect(onRetry).toHaveBeenCalledTimes(1);
    expect(onBootstrap).toHaveBeenCalledTimes(1);
  });
});
