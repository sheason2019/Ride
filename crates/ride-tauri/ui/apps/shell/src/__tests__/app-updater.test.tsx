import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import { installAndroidApk } from '../state/androidEntryBridge';
import type { HostBridge } from '../state/hostBridge';
import type { AppUpdateProgressEvent } from '../state/hostTypes';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  let state: Record<string, unknown> = { theme: 'light', locale: 'en' };
  return {
    stateLoad: vi.fn().mockImplementation(async () => ({ ...state })),
    statePatch: vi.fn().mockImplementation(async (patch: Record<string, unknown>) => {
      state = { ...state, ...patch };
      return { ...state };
    }),
    centralsLoad: vi.fn().mockResolvedValue({
      centrals: [],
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
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    centralForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({ id: 'm', version: '0.1.0', enabled: true, pending: [] }),
    moduleInstallBytes: vi.fn().mockResolvedValue({ id: 'm', version: '0.1.0', enabled: true, pending: [] }),
    moduleSetEnabled: vi.fn().mockResolvedValue({ id: 'm', version: '0.1.0', enabled: true, pending: [] }),
    modulesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncModules: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 0, ui_module_count: 0 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
    aboutInfo: vi.fn().mockResolvedValue({
      app_license: 'MIT OR Apache-2.0',
      peer: {
        version: '0.1.2-rc.2',
        protocol: '0.1.2',
        git_sha: 'abc12345',
        build_time: '2026-12-29T12:00:00Z',
      },
      sources: [],
      license_groups: [],
      license_texts: {},
      total_dependencies: 0,
    }),
    ...overrides,
  };
}

type WindowWithAndroidMain = Window & {
  RideAndroidMain?: { installApk?: (apkPath: string) => string };
};

afterEach(() => {
  window.location.hash = '';
  delete (window as WindowWithAndroidMain).RideAndroidMain;
  vi.restoreAllMocks();
});

describe('installAndroidApk bridge parser', () => {
  it('maps native bridge return values cleanly and returns null when unavailable', () => {
    expect(installAndroidApk('/cache/updates/ride.apk')).toBeNull();

    const mockInstall = vi.fn<(_path: string) => string>();
    (window as WindowWithAndroidMain).RideAndroidMain = { installApk: mockInstall };

    mockInstall.mockReturnValueOnce('started');
    expect(installAndroidApk('/cache/updates/ride.apk')).toBe('started');

    mockInstall.mockReturnValueOnce('permission_required');
    expect(installAndroidApk('/cache/updates/ride.apk')).toBe('permission_required');

    mockInstall.mockReturnValueOnce('error:invalid apk path');
    expect(installAndroidApk('/cache/updates/ride.apk')).toEqual({ error: 'invalid apk path' });

    mockInstall.mockReturnValueOnce('unexpected_value');
    expect(installAndroidApk('/cache/updates/ride.apk')).toEqual({ error: 'unexpected_value' });
  });
});

describe('App updater (channels, badges, desktop & Android install flows)', () => {
  it('shows badges on startup update detection, switches stable/beta channel, and streams desktop install progress', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const hooks: {
      emitProgress: ((ev: AppUpdateProgressEvent) => void) | null;
      resolveInstall: ((v: { status: 'restarting' }) => void) | null;
    } = {
      emitProgress: null,
      resolveInstall: null,
    };

    const appUpdateCheck = vi.fn().mockImplementation(async (channel?: 'stable' | 'beta' | null) => {
      if (channel === 'stable') {
        return {
          status: 'up_to_date' as const,
          channel: 'stable' as const,
          current_version: '0.1.2-rc.2',
          release_page_url: 'https://github.com/sheason2019/Ride/releases',
          can_install_in_app: false,
        };
      }
      return {
        status: 'update_available' as const,
        channel: 'beta' as const,
        current_version: '0.1.2-rc.2',
        version: '0.1.2-rc.3',
        notes: 'Fixes updater flow and performance.',
        release_page_url: 'https://github.com/sheason2019/Ride/releases/tag/v0.1.2-rc.3',
        can_install_in_app: true,
      };
    });

    const appUpdateInstall = vi.fn().mockImplementation(
      async (_channel, onProgress: (ev: AppUpdateProgressEvent) => void) => {
        hooks.emitProgress = onProgress;
        return new Promise<{ status: 'restarting' }>((resolve) => {
          hooks.resolveInstall = resolve;
        });
      },
    );

    const bridge = makeBridge({
      appUpdateCheck,
      appUpdateInstall,
    });

    render(<App bridge={bridge} />);

    // Startup silent check surfaces update dot on settings button.
    await waitFor(
      () => {
        expect(screen.getByTestId('central-settings-update-dot')).toBeInTheDocument();
      },
      { timeout: 3000 },
    );

    // Open settings popover and verify version badge beside About.
    await user.click(screen.getByTestId('central-settings-btn'));
    expect(screen.getByTestId('settings-about-update-badge')).toHaveTextContent('v0.1.2-rc.3');

    // Navigate into About and verify update section + release notes.
    await user.click(screen.getByTestId('settings-open-about-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-section')).toBeInTheDocument();
    });
    expect(screen.getByTestId('about-update-badge')).toHaveTextContent('v0.1.2-rc.3');
    expect(screen.getByTestId('about-update-notes')).toHaveTextContent(
      'Fixes updater flow and performance.',
    );

    // Switch channel to Stable -> persists update_channel and re-checks.
    await user.click(screen.getByTestId('about-update-channel-stable'));
    await waitFor(() => {
      expect(bridge.statePatch).toHaveBeenCalledWith({ update_channel: 'stable' });
      expect(appUpdateCheck).toHaveBeenCalledWith('stable');
      expect(screen.getByTestId('about-update-status')).toHaveTextContent("You're up to date.");
    });

    // Switch back to Beta -> finds update again, then start download & install.
    await user.click(screen.getByTestId('about-update-channel-beta'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-install-btn')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('about-update-install-btn'));
    await waitFor(() => {
      expect(appUpdateInstall).toHaveBeenCalledWith('beta', expect.any(Function));
    });

    act(() => {
      hooks.emitProgress?.({
        phase: 'downloading',
        bytes_done: 5 * 1024 * 1024,
        bytes_total: 10 * 1024 * 1024,
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('50%');
    });

    act(() => {
      hooks.emitProgress?.({ phase: 'verifying' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent(
        'Verifying package signature',
      );
    });

    await act(async () => {
      hooks.resolveInstall?.({ status: 'restarting' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('Restarting Ride');
    });
  });

  it('handles Android unknown-sources permission handoff and cached APK resume', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const installAndroidApkFn = vi.fn().mockReturnValue('started' as const);
    const appUpdateInstall = vi.fn().mockResolvedValue({
      status: 'android_permission_required' as const,
      apk_path: '/data/user/0/com.ride.app/cache/updates/ride-0.1.3.apk',
    });

    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en', update_channel: 'stable' }),
      appUpdateCheck: vi.fn().mockResolvedValue({
        status: 'update_available' as const,
        channel: 'stable' as const,
        current_version: '0.1.2',
        version: '0.1.3',
        release_page_url: 'https://github.com/sheason2019/Ride/releases/tag/v0.1.3',
        can_install_in_app: true,
      }),
      appUpdateInstall,
      installAndroidApk: installAndroidApkFn,
    });

    window.location.hash = '#/central/about';
    render(<App bridge={bridge} />);

    await waitFor(
      () => {
        expect(screen.getByTestId('about-update-install-btn')).toBeInTheDocument();
      },
      { timeout: 3000 },
    );

    await user.click(screen.getByTestId('about-update-install-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-android-permission-hint')).toBeInTheDocument();
    });
    expect(screen.getByTestId('about-update-install-btn')).toHaveTextContent('Continue install');

    // Tapping Continue install resumes directly via cached APK without re-downloading.
    await user.click(screen.getByTestId('about-update-install-btn'));
    expect(installAndroidApkFn).toHaveBeenCalledWith(
      '/data/user/0/com.ride.app/cache/updates/ride-0.1.3.apk',
    );
    expect(appUpdateInstall).toHaveBeenCalledTimes(1);
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('Installer opened');
    });
  });

  it('surfaces error instead of false success when apk_ready lacks Android installer bridge', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en', update_channel: 'stable' }),
      appUpdateCheck: vi.fn().mockResolvedValue({
        status: 'update_available' as const,
        channel: 'stable' as const,
        current_version: '0.1.2',
        version: '0.1.3',
        release_page_url: 'https://github.com/sheason2019/Ride/releases/tag/v0.1.3',
        can_install_in_app: true,
      }),
      appUpdateInstall: vi.fn().mockResolvedValue({
        status: 'apk_ready' as const,
        apk_path: '/data/user/0/com.ride.app/cache/updates/ride-0.1.3.apk',
      }),
    });

    window.location.hash = '#/central/about';
    render(<App bridge={bridge} />);

    await waitFor(
      () => {
        expect(screen.getByTestId('about-update-install-btn')).toBeInTheDocument();
      },
      { timeout: 3000 },
    );

    await user.click(screen.getByTestId('about-update-install-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-error')).toHaveTextContent(
        'Android installer bridge is unavailable',
      );
    });
    expect(screen.getByTestId('about-update-status')).not.toHaveTextContent('Installer opened');
  });

  it('shows macOS readonly guidance and keeps retry button clickable on error', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const appUpdateCheck = vi.fn().mockResolvedValue({
      status: 'update_available' as const,
      channel: 'stable' as const,
      current_version: '0.1.2',
      version: '0.1.3',
      release_page_url: 'https://github.com/sheason2019/Ride/releases/tag/v0.1.3',
      can_install_in_app: true,
    });

    const installHooks: {
      emitProgress: ((ev: AppUpdateProgressEvent) => void) | null;
      resolveInstall: ((v: { status: 'restarting' }) => void) | null;
    } = { emitProgress: null, resolveInstall: null };

    let installCount = 0;
    const appUpdateInstall = vi.fn().mockImplementation(
      async (_channel, onProgress: (ev: AppUpdateProgressEvent) => void) => {
        installCount += 1;
        if (installCount === 1) {
          throw {
            code: 'update_readonly_location',
            message: 'Read-only file system',
          };
        }
        installHooks.emitProgress = onProgress;
        return new Promise<{ status: 'restarting' }>((resolve) => {
          installHooks.resolveInstall = resolve;
        });
      },
    );

    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en', update_channel: 'stable' }),
      appUpdateCheck,
      appUpdateInstall,
    });

    window.location.hash = '#/central/about';
    render(<App bridge={bridge} />);

    await waitFor(
      () => {
        expect(screen.getByTestId('about-update-install-btn')).toBeInTheDocument();
      },
      { timeout: 3000 },
    );

    // First install attempt fails with update_readonly_location; retry button remains clickable.
    await user.click(screen.getByTestId('about-update-install-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-error')).toHaveTextContent('/Applications');
      expect(screen.getByTestId('about-update-install-btn')).toBeEnabled();
    });

    // Retry directly from the error state (without needing to re-check first).
    await user.click(screen.getByTestId('about-update-install-btn'));
    await waitFor(() => {
      expect(appUpdateInstall).toHaveBeenCalledTimes(2);
    });

    act(() => {
      installHooks.emitProgress?.({
        phase: 'downloading',
        bytes_done: 2 * 1024 * 1024,
        bytes_total: 8 * 1024 * 1024,
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('25%');
    });

    await act(async () => {
      installHooks.resolveInstall?.({ status: 'restarting' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('Restarting Ride');
    });
  });

  it('ignores a stale in-flight checkForUpdates resolving while installUpdate is downloading', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const pendingSilentCheck: { resolve: ((v: unknown) => void) | null } = { resolve: null };
    let call = 0;
    const appUpdateCheck = vi.fn().mockImplementation(async () => {
      call += 1;
      if (call === 1) {
        return {
          status: 'update_available' as const,
          channel: 'stable' as const,
          current_version: '0.1.2',
          version: '0.1.3',
          release_page_url: 'https://github.com/sheason2019/Ride/releases/tag/v0.1.3',
          can_install_in_app: true,
        };
      }
      return new Promise((resolve) => {
        pendingSilentCheck.resolve = resolve;
      });
    });

    const installHooks: {
      emitProgress: ((ev: AppUpdateProgressEvent) => void) | null;
      resolveInstall: ((v: { status: 'restarting' }) => void) | null;
    } = { emitProgress: null, resolveInstall: null };

    const appUpdateInstall = vi.fn().mockImplementation(
      async (_channel, onProgress: (ev: AppUpdateProgressEvent) => void) => {
        installHooks.emitProgress = onProgress;
        return new Promise<{ status: 'restarting' }>((resolve) => {
          installHooks.resolveInstall = resolve;
        });
      },
    );

    const bridge = makeBridge({
      stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en', update_channel: 'stable' }),
      appUpdateCheck,
      appUpdateInstall,
    });

    window.location.hash = '#/central/about';
    render(<App bridge={bridge} />);

    // First manually check immediately (before the 1200ms startup timer fires).
    await waitFor(() => {
      expect(screen.getByTestId('about-update-check-btn')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('about-update-check-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-install-btn')).toBeInTheDocument();
    });

    // Wait for the delayed silent startup check to start (it stays in-flight).
    await waitFor(
      () => {
        expect(pendingSilentCheck.resolve).not.toBeNull();
      },
      { timeout: 3000 },
    );

    // Start installing while the silent check is still in-flight.
    await user.click(screen.getByTestId('about-update-install-btn'));
    await waitFor(() => {
      expect(appUpdateInstall).toHaveBeenCalledTimes(1);
    });
    act(() => {
      installHooks.emitProgress?.({
        phase: 'downloading',
        bytes_done: 4 * 1024 * 1024,
        bytes_total: 10 * 1024 * 1024,
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('40%');
    });

    // Now the stale silent check finishes — it must NOT clobber the active 40% download!
    await act(async () => {
      pendingSilentCheck.resolve?.({
        status: 'up_to_date',
        channel: 'stable',
        current_version: '0.1.2',
        release_page_url: 'https://github.com/sheason2019/Ride/releases',
        can_install_in_app: false,
      });
    });
    expect(screen.getByTestId('about-update-status')).toHaveTextContent('40%');
    expect(screen.getByTestId('about-update-progress')).toBeInTheDocument();

    await act(async () => {
      installHooks.resolveInstall?.({ status: 'restarting' });
    });
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('Restarting Ride');
    });
  });

  it('renders isolated PR badge in dev flavor without Stable/Beta toggle', async () => {
    const user = userEvent.setup();
    const devBridge = makeBridge({
      appUpdateCheck: vi.fn().mockResolvedValue({
        status: 'update_available',
        flavor: 'dev',
        channel: 'pr',
        pr_number: 23,
        current_version: '0.1.2-pr.23.42',
        version: '0.1.2-pr.23.45',
        release_page_url: 'https://github.com/sheason2019/Ride/releases/tag/v0.1.2-pr.23.45',
        can_install_in_app: true,
      }),
    });

    render(<App bridge={devBridge} />);
    await waitFor(
      () => {
        expect(screen.getByTestId('central-settings-update-dot')).toBeInTheDocument();
      },
      { timeout: 3000 },
    );
    await user.click(screen.getByTestId('central-settings-btn'));
    await user.click(screen.getByTestId('settings-open-about-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-channel-pr')).toHaveTextContent('PR #23');
    });
    expect(screen.queryByTestId('about-update-channel-group')).not.toBeInTheDocument();
    expect(screen.getByTestId('about-update-install-btn')).toBeInTheDocument();
  });

  it('disables updates cleanly in local debug flavor', async () => {
    const user = userEvent.setup();
    const debugBridge = makeBridge({
      appUpdateCheck: vi.fn().mockResolvedValue({
        status: 'unsupported_platform',
        flavor: 'debug',
        channel: 'stable',
        current_version: '0.1.2-rc.3',
        release_page_url: 'https://github.com/sheason2019/Ride/releases',
        can_install_in_app: false,
      }),
    });

    render(<App bridge={debugBridge} />);
    await user.click(await screen.findByTestId('central-settings-btn'));
    await user.click(screen.getByTestId('settings-open-about-btn'));
    await waitFor(
      () => {
        expect(screen.getByTestId('about-update-status')).toHaveTextContent('Local debug build');
      },
      { timeout: 3000 },
    );
    expect(screen.queryByTestId('about-update-channel-group')).not.toBeInTheDocument();
    expect(screen.queryByTestId('about-update-check-btn')).not.toBeInTheDocument();
  });

  it('keeps isolated PR #23 badge and hides Stable/Beta toggle when dev update check fails offline', async () => {
    const user = userEvent.setup();
    const offlineDevBridge = makeBridge({
      aboutInfo: vi.fn().mockResolvedValue({
        app_license: 'MIT',
        peer: {
          version: '0.1.2-pr.23.42',
          protocol: '0.1.2',
          flavor: 'dev',
          git_sha: 'abc12345',
          build_time: '2027-01-02T00:00:00Z',
        },
        sources: [],
        license_groups: [],
        total_dependencies: 0,
      }),
      appUpdateCheck: vi.fn().mockRejectedValue({
        code: 'update_network',
        message: 'offline',
      }),
    });

    render(<App bridge={offlineDevBridge} />);
    await user.click(await screen.findByTestId('central-settings-btn'));
    await user.click(screen.getByTestId('settings-open-about-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-channel-pr')).toHaveTextContent('PR #23');
    });
    expect(screen.queryByTestId('about-update-channel-group')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('about-update-check-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-error')).toBeInTheDocument();
    });
    expect(screen.getByTestId('about-update-channel-pr')).toHaveTextContent('PR #23');
    expect(screen.queryByTestId('about-update-channel-group')).not.toBeInTheDocument();
  });

  it('immediately renders debug disabled state from peer BuildInfo before appUpdateCheck resolves', async () => {
    const user = userEvent.setup();
    const pendingDebugBridge = makeBridge({
      aboutInfo: vi.fn().mockResolvedValue({
        app_license: 'MIT',
        peer: {
          version: '0.1.2-rc.3',
          protocol: '0.1.2',
          flavor: 'debug',
          git_sha: 'abc12345',
          build_time: '2027-01-02T00:00:00Z',
        },
        sources: [],
        license_groups: [],
        total_dependencies: 0,
      }),
      appUpdateCheck: vi.fn().mockReturnValue(new Promise(() => {})),
    });

    render(<App bridge={pendingDebugBridge} />);
    await user.click(await screen.findByTestId('central-settings-btn'));
    await user.click(screen.getByTestId('settings-open-about-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('about-update-status')).toHaveTextContent('Local debug build');
    });
    expect(screen.queryByTestId('about-update-channel-group')).not.toBeInTheDocument();
    expect(screen.queryByTestId('about-update-check-btn')).not.toBeInTheDocument();
  });
});

describe('hostApi.appUpdateInstall Android apk_ready handoff', () => {
  it('throws when RideAndroidMain.installApk is missing or returns an error, and maps started/permission_required', async () => {
    const mockInvoke = vi.fn().mockResolvedValue({
      status: 'apk_ready',
      apk_path: '/data/user/0/com.ride.app/cache/updates/ride-0.1.3.apk',
    });
    vi.doMock('@tauri-apps/api/core', () => ({
      invoke: mockInvoke,
      Channel: class {
        onmessage: ((ev: unknown) => void) | null = null;
      },
    }));
    vi.resetModules();
    const { hostApi } = await import('../state/hostApi');

    // Missing Android native bridge -> rejects instead of returning raw apk_ready.
    await expect(hostApi.appUpdateInstall('stable', () => {})).rejects.toEqual({
      code: 'update_android_install',
      message: 'Android installer bridge is unavailable',
    });

    // Bridge returns error:... -> rejects with update_android_install.
    const installApk = vi.fn<(_p: string) => string>();
    (window as WindowWithAndroidMain).RideAndroidMain = { installApk };
    installApk.mockReturnValueOnce('error:activity not found');
    await expect(hostApi.appUpdateInstall('stable', () => {})).rejects.toEqual({
      code: 'update_android_install',
      message: 'activity not found',
    });

    // Bridge returns permission_required -> preserves apk_path.
    installApk.mockReturnValueOnce('permission_required');
    await expect(hostApi.appUpdateInstall('stable', () => {})).resolves.toEqual({
      status: 'android_permission_required',
      apk_path: '/data/user/0/com.ride.app/cache/updates/ride-0.1.3.apk',
    });

    // Bridge returns started -> maps to android_installer_started.
    installApk.mockReturnValueOnce('started');
    await expect(hostApi.appUpdateInstall('stable', () => {})).resolves.toEqual({
      status: 'android_installer_started',
    });

    vi.doUnmock('@tauri-apps/api/core');
    vi.resetModules();
  });
});
