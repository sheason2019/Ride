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

describe('Two-tier Daemon management & workspace shell', () => {
  it('renders standalone full-screen Daemon management page (no sidebar/bottom nav) when zero ride-std is installed', async () => {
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
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.getByTestId('daemon-header')).toBeInTheDocument();
    });

    // Tier-1 standalone page: NO Tier-2 workspace chrome (sidebar, bottom nav, host-ready-screen)
    expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
    expect(screen.queryByTestId('navigation-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('daemon-enter-workspace-btn')).not.toBeInTheDocument();

    // Should NOT show any error alert or blocking screen
    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.getByTestId('daemon-status-banner')).toHaveTextContent('尚未安装 ride-std 扩展包');

    // Daemon connection & bundle install controls are immediately accessible
    expect(screen.getByTestId('daemon-connections-card')).toBeInTheDocument();
    expect(screen.getByText('https://daemon.example')).toBeInTheDocument();
    expect(screen.getByTestId('settings-bundles-tab')).toBeInTheDocument();

    // Switching to a ready daemon transitions seamlessly into Tier-2 workspace
    await user.click(screen.getByText('https://daemon.example'));
    expect(bridge.daemonSwitch).toHaveBeenCalledWith('https://daemon.example', null);
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    });
  });

  it('stays on standalone Daemon management page when initial daemon boot fails and recovers on Retry', async () => {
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
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.getByText('Not connected to a daemon')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
    expect(screen.getByTestId('daemon-connections-card')).toBeInTheDocument();

    await user.click(screen.getByRole('button', { name: 'retry' }));
    await waitFor(() => {
      expect(screen.getByText('ride-std bundle is not installed yet')).toBeInTheDocument();
      expect(screen.getByTestId('settings-bundles-tab')).toBeInTheDocument();
    });
  });

  it('transitions from missing ride-std install -> permission approval -> Enter workspace CTA into Tier-2 Chat', async () => {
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

    // Install ride-std directly on standalone Daemon page
    const input = screen.getByLabelText('GitHub repo or bundle URL');
    await user.type(input, 'ride-org/ride-std');
    await user.click(screen.getByTestId('bundle-install-url-btn'));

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
    });

    // Primary CTA appears in standalone Daemon header
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent('Enter workspace');
    });

    // Clicking "Enter workspace" enters Tier-2 ResponsiveScaffold + ChatScreen
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('navigation-rail')).toBeInTheDocument();
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
      expect(screen.getByTestId('composer-input')).toBeInTheDocument();
    });
  });

  it('auto-enters Tier-2 ResponsiveScaffold when engineReady becomes true on sync, switches to Tier-1 Daemon page via pill, and returns cleanly', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;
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
        bundle_sync: { phase: 'connecting' },
      }),
      subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
        eventCb = cb;
      }),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
    });

    // Initial auto-sync completes with compatible ride-std -> automatically enters Tier-2
    act(() => {
      eventCb!({
        type: 'bundle_sync',
        data: { phase: 'ready', has_engine: true, module_count: 10 },
      });
      eventCb!({ type: 'engine_ready', data: true });
    });

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('navigation-rail')).toBeInTheDocument();
      expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    });

    // Tier-2 navigation rail must NOT contain a Daemon nav tab
    const rail = screen.getByTestId('navigation-rail');
    expect(rail.querySelector('nav')).not.toHaveTextContent('Daemon');

    // Clicking the Daemon status pill switches directly to full-screen Tier-1 DaemonScreen
    await user.click(screen.getByTestId('daemon-switch-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toHaveTextContent('返回工作区');
    });

    // Clicking "返回工作区" returns cleanly to Tier-2 ResponsiveScaffold
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('navigation-rail')).toBeInTheDocument();
      expect(screen.queryByTestId('daemon-screen')).not.toBeInTheDocument();
    });

    // If engine_ready later drops to false, app returns to standalone DaemonScreen automatically
    act(() => {
      eventCb!({ type: 'engine_ready', data: false });
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });
  });

  it('renders standalone Daemon management page on ABI mismatch and keeps glass.css controls interactive', async () => {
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
        expect(screen.getByTestId('daemon-screen')).toBeInTheDocument();
        expect(screen.getByTestId('daemon-status-banner')).toHaveTextContent(
          '当前 Daemon 上的 ride-std 版本与客户端不兼容',
        );
      });

      // Standalone Tier-1 page: NO Tier-2 scaffold or blocking alert
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
      expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
      expect(screen.queryByTestId('navigation-bar')).not.toBeInTheDocument();
      expect(screen.queryByRole('alert')).not.toBeInTheDocument();
      expect(screen.getByTestId('daemon-sync-detail')).toHaveTextContent(
        'client bundle ABI mismatch: host expects 0.1.0',
      );

      // Ambient backdrop must remain an isolated empty sibling layer, never wrapping interactive UI
      const canvas = container.querySelector('.ride-ambient-canvas');
      expect(canvas).not.toBeNull();
      expect(canvas).toHaveAttribute('aria-hidden', 'true');
      expect(canvas?.contains(screen.getByTestId('daemon-screen'))).toBe(false);

      const upgradeBtn = screen.getByRole('button', { name: '升级 ride-std' });
      const retrySyncBtn = screen.getByRole('button', { name: '重试同步' });
      const themeBtn = screen.getByTestId('theme-menu-btn');

      for (const el of [upgradeBtn, retrySyncBtn, themeBtn]) {
        let cur: HTMLElement | null = el;
        while (cur && cur !== document.body) {
          const style = getComputedStyle(cur);
          expect(style.pointerEvents).not.toBe('none');
          expect(style.zIndex).not.toBe('-1');
          cur = cur.parentElement;
        }
      }

      // Theme toggle works on standalone Daemon header
      await user.click(themeBtn);
      await waitFor(() => {
        expect(screen.getByText('深色')).toBeInTheDocument();
      });
      await user.click(screen.getByText('深色'));
      expect(bridge.prefsSave).toHaveBeenCalledWith('theme', 'dark');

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
