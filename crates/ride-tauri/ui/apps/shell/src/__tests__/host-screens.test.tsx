import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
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
    daemonReconnect: vi.fn().mockResolvedValue(undefined),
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
    bundleUpgrade: vi.fn().mockResolvedValue({
      name: 'ride-std',
      version: '0.2.0',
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
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue(false),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleZip: vi.fn().mockResolvedValue(null),
    selected: vi.fn().mockResolvedValue(null),
    liveState: vi.fn().mockResolvedValue({
      inbox: [],
      busy: false,
      state_label: null,
      started: false,
      row_count: 0,
    }),
    rowCount: vi.fn().mockResolvedValue(0),
    extHttp: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } }),
    meta: vi.fn().mockResolvedValue({
      efforts: ['low', 'medium', 'high'],
      api_types: ['anthropic', 'openai-responses'],
      default_api_type: 'anthropic',
    }),
    getConfig: vi.fn().mockResolvedValue({ providers: {} }),
    configIssues: vi.fn().mockResolvedValue([]),
    ...overrides,
  };
}

describe('Daemon-first startup & graceful degradation without ride-std', () => {
  it('enters normal shell on Daemon management page when zero ride-std is installed', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const bridge = makeBridge({
      prefsLoad: vi.fn().mockResolvedValue({
        sidebar: 'shown',
        sidebar_mode: '',
        theme: 'light',
        locale: 'zh',
        daemons: [{ url: 'https://daemon.example', token: 'tok', last_used: '2026-12-07T00:00:00Z' }],
        current: '',
        token: '',
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('navigation-rail')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    });

    // Should NOT show any error alert or blocking screen
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.getByTestId('daemon-status-banner')).toHaveTextContent('尚未安装 ride-std 扩展包');

    // Daemon connection & bundle install controls are immediately accessible
    expect(screen.getByTestId('daemon-connections-card')).toBeInTheDocument();
    expect(screen.getByText('https://daemon.example')).toBeInTheDocument();
    expect(screen.getByTestId('settings-bundles-tab')).toBeInTheDocument();

    // Switching daemon from Daemon management page works cleanly
    await user.click(screen.getByText('https://daemon.example'));
    expect(bridge.daemonSwitch).toHaveBeenCalledWith('https://daemon.example', null);
  });

  it('allows entering Daemon management page even when initial daemon boot fails and recovers on Retry', async () => {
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
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.getByText('Not connected to a daemon')).toBeInTheDocument();
    });

    // Daemon connections card stays accessible so user can switch or start local daemon
    expect(screen.getByTestId('daemon-connections-card')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'retry' }));
    await waitFor(() => {
      expect(screen.getByText('ride-std bundle is not installed yet')).toBeInTheDocument();
      expect(screen.getByTestId('settings-bundles-tab')).toBeInTheDocument();
    });
  });

  it('shows calm degraded empty states in Chat, Workspace, and Settings Models when ride-std is absent', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    });

    // Navigate to Chat -> calm degraded notice, no Composer or row fetches
    await user.click(screen.getByRole('button', { name: 'Chat' }));
    await waitFor(() => {
      expect(screen.getByTestId('chat-engine-unavailable')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('composer-input')).not.toBeInTheDocument();
    expect(bridge.rowCount).not.toHaveBeenCalled();

    // Clicking "Go to Daemon Management" returns directly to daemon-screen
    await user.click(screen.getByRole('button', { name: 'Go to Daemon Management' }));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    });

    // Navigate to Workspace -> calm degraded notice, no extHttp calls fired
    await user.click(screen.getByRole('button', { name: 'Workspace' }));
    await waitFor(() => {
      expect(screen.getByTestId('workspace-engine-unavailable')).toBeInTheDocument();
    });
    expect(bridge.extHttp).not.toHaveBeenCalled();

    // Navigate to Settings -> Models -> calm degraded notice, no getConfig calls fired
    await user.click(screen.getByRole('button', { name: 'Settings' }));
    await user.click(screen.getByRole('radio', { name: 'Models' }));
    await waitFor(() => {
      expect(screen.getByTestId('models-engine-unavailable')).toBeInTheDocument();
    });
    expect(bridge.getConfig).not.toHaveBeenCalled();
  });

  it('transitions seamlessly from missing ride-std install -> permission approval -> full Chat/Workspace hydration without restart', async () => {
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
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    });

    // Install ride-std directly from Daemon management page
    const input = screen.getByLabelText('GitHub repo or bundle URL');
    await user.type(input, 'ride-org/ride-std');
    await user.click(screen.getByTestId('bundle-install-url-btn'));

    // Permission approval dialog pops automatically
    await waitFor(() => {
      expect(screen.getByText('Approve ride-std')).toBeInTheDocument();
    });
    await user.click(screen.getByRole('button', { name: 'Approve and enable' }));
    expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('ride-std', true, ['host_fs', 'host_net']);

    // Simulate compatible ride-std sync completing on host event stream
    act(() => {
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', has_engine: true, module_count: 10 },
      });
      eventCb!({ type: 'engine_ready', data: true });
      eventCb!({
        type: 'models',
        data: [
          {
            id: 'claude-4',
            name: 'claude-4',
            provider: 'anthropic',
            default: true,
            input: ['text'],
            effort: ['low', 'medium', 'high'],
          },
        ],
      });
      eventCb!({
        type: 'agents',
        data: [
          {
            id: 'agent-1',
            name: 'Main Assistant',
            model: 'claude-4',
            effort: 'medium',
            parent_id: null,
            state: 'Idle',
            busy: false,
            failed: null,
            interrupted: false,
            state_label: 'Idle',
            status_label: 'Idle',
            usage_parts: [],
            time_label: 'now',
            context_label: null,
          },
        ],
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('daemon-go-chat-btn')).toBeInTheDocument();
    });

    // Clicking Open Chat enters full working ChatScreen immediately
    await user.click(screen.getByTestId('daemon-go-chat-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
      expect(screen.getByTestId('composer-input')).toBeInTheDocument();
    });
  });

  it('lands on Daemon management page with calm upgrade notice on ABI mismatch and keeps glass.css controls interactive', async () => {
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
        bundlesList: vi.fn().mockResolvedValue([
          {
            name: 'ride-std',
            version: '0.0.9',
            enabled: true,
            declared: [],
            approved: [],
            pending: [],
            modules: ['ride-std-client'],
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
        expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
        expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
        expect(screen.getByTestId('daemon-status-banner')).toHaveTextContent(
          '当前 Daemon 上的 ride-std 版本与客户端不兼容',
        );
      });

      // Should NOT render a blocking alert screen
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
      expect(screen.getByTestId('daemon-sync-detail')).toHaveTextContent(
        'client bundle ABI mismatch: host expects 0.1.0',
      );

      // Ambient backdrop must remain an isolated empty sibling layer, never wrapping interactive UI
      const canvas = container.querySelector('.ride-ambient-canvas');
      expect(canvas).not.toBeNull();
      expect(canvas).toHaveAttribute('aria-hidden', 'true');
      expect(canvas?.contains(screen.getByTestId('daemon-screen'))).toBe(false);
      expect(canvas?.contains(screen.getByTestId('daemon-switch-btn'))).toBe(false);

      const upgradeBtn = screen.getByRole('button', { name: '升级 ride-std' });
      const retrySyncBtn = screen.getByRole('button', { name: '重试同步' });
      const sidebarDaemonPill = screen.getByTestId('daemon-switch-btn');

      for (const el of [upgradeBtn, retrySyncBtn, sidebarDaemonPill]) {
        let cur: HTMLElement | null = el;
        while (cur && cur !== document.body) {
          const style = getComputedStyle(cur);
          expect(style.pointerEvents).not.toBe('none');
          expect(style.zIndex).not.toBe('-1');
          cur = cur.parentElement;
        }
      }

      // Daemon switcher pill opens DaemonManager dialog and closes cleanly
      await user.click(sidebarDaemonPill);
      await waitFor(() => {
        expect(screen.getByRole('dialog')).toBeInTheDocument();
      });
      await user.click(screen.getByRole('button', { name: '取消' }));
      await waitFor(() => {
        expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
      });

      // Retry sync catches rejection cleanly without unhandled rejection
      await user.click(retrySyncBtn);
      await waitFor(() => {
        expect(syncBundles).toHaveBeenCalledTimes(1);
        expect(screen.getByTestId('daemon-sync-detail')).toHaveTextContent(
          'client bundle ABI mismatch (retry)',
        );
      });

      // Upgrade button invokes bundleUpgrade on ride-std
      await user.click(upgradeBtn);
      await waitFor(() => {
        expect(bridge.bundleUpgrade).toHaveBeenCalledWith('ride-std', []);
      });
    } finally {
      styleEl.remove();
    }
  });
});
