import fs from 'node:fs';
import path from 'node:path';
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

  it('keeps sync-error screen and top-right daemon pill interactive with glass.css applied', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const glassCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/tokens/src/glass.css'),
      'utf8',
    );
    const styleEl = document.createElement('style');
    styleEl.textContent = glassCss;
    document.head.appendChild(styleEl);

    try {
      const syncBundles = vi
        .fn()
        .mockRejectedValueOnce({ code: 'api', message: 'client bundle ABI mismatch (retry)' });
      const bridge = makeBridge({
        prefsLoad: vi.fn().mockResolvedValue({
          sidebar: 'shown',
          sidebar_mode: '',
          theme: 'light',
          locale: 'zh',
          daemons: [],
          current: '',
          token: '',
        }),
        bootStart: vi.fn().mockResolvedValue({
          ready: true,
          engine_ready: false,
          url: 'http://127.0.0.1:17433',
          selected: null,
          bundle_sync: {
            phase: 'error',
            message: 'client bundle ABI mismatch: host expects 0.1.0',
          },
        }),
        syncBundles,
      });

      const { container } = render(<App bridge={bridge} />);

      await waitFor(() => {
        expect(screen.getByTestId('bundle-sync-screen')).toBeInTheDocument();
        expect(screen.getByRole('alert')).toHaveTextContent('client bundle ABI mismatch');
      });

      // Ambient backdrop must be a dedicated empty layer, never wrapping interactive UI
      const canvas = container.querySelector('.ride-ambient-canvas');
      expect(canvas).not.toBeNull();
      expect(canvas).toHaveAttribute('aria-hidden', 'true');
      expect(canvas?.contains(screen.getByTestId('bundle-sync-screen'))).toBe(false);
      expect(canvas?.contains(screen.getByTestId('daemon-switch-btn'))).toBe(false);

      const retryBtn = screen.getByRole('button', { name: '重试' });
      const installBtn = screen.getByRole('button', { name: '安装扩展包…' });
      const daemonBtn = screen.getByRole('button', { name: '连接 Daemon' });
      const topDaemonPill = screen.getByTestId('daemon-switch-btn');

      for (const el of [retryBtn, installBtn, daemonBtn, topDaemonPill]) {
        let cur: HTMLElement | null = el;
        while (cur && cur !== document.body) {
          const style = getComputedStyle(cur);
          expect(style.pointerEvents).not.toBe('none');
          expect(style.zIndex).not.toBe('-1');
          cur = cur.parentElement;
        }
      }

      // Top-right "本机" pill opens DaemonManager and closes cleanly
      await user.click(topDaemonPill);
      await waitFor(() => {
        expect(screen.getByRole('dialog')).toBeInTheDocument();
      });
      await user.click(screen.getByRole('button', { name: '取消' }));
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      });

      // "连接 Daemon" button opens DaemonManager
      await user.click(daemonBtn);
      await waitFor(() => {
        expect(screen.getByRole('dialog')).toBeInTheDocument();
      });
      await user.click(screen.getByRole('button', { name: '取消' }));
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      });

      // "重试" triggers syncBundles and cleanly catches failure without unhandled rejection
      await user.click(retryBtn);
      await waitFor(() => {
        expect(syncBundles).toHaveBeenCalledTimes(1);
        expect(screen.getByRole('alert')).toHaveTextContent('client bundle ABI mismatch (retry)');
      });

      // "安装扩展包…" switches to EngineBootstrapScreen
      await user.click(installBtn);
      await waitFor(() => {
        expect(screen.getByTestId('engine-bootstrap-screen')).toBeInTheDocument();
      });
    } finally {
      styleEl.remove();
    }
  });
});
