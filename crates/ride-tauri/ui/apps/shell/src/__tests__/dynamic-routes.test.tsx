import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';
import {
  resolveUiModuleTitle,
  type ModuleView,
  type HostEventFrame,
  type SyncedUiModule,
} from '../state/hostTypes';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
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
    moduleInstallUrl: vi.fn().mockResolvedValue({
      id: 'local/custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    moduleInstallBytes: vi.fn().mockResolvedValue({
      id: 'local/custom-notes',
      version: '0.1.0',
      enabled: true,
      pending: [],
    }),
    candidateList: vi.fn().mockResolvedValue({ sources: [], modules: [] }),
    candidateUpgrade: vi.fn().mockResolvedValue({ results: [], succeeded: 0, failed: 0 }),
    moduleSetEnabled: vi.fn().mockResolvedValue({
      id: 'local/custom-notes',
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

describe('Dynamic micro-frontend entries & origin isolation', () => {
  it('lists Peer and Central web entries on Central detail, opens them directly at /, switches entries, and handles disable/re-enable cleanly', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let eventCb: ((frame: HostEventFrame) => void) | null = null;

    const uiModules: SyncedUiModule[] = [
      {
        id: 'alpha/shared-name',
        storage_key: 'alpha-shared-name',
        version: '0.1.0',
        ui_sha256: 'sha-alpha',
        origin_url: 'http://alpha-shared-name.localhost:41000',
        host_role: 'peer',
        title: 'Alpha App',
        title_i18n: { zh: '阿尔法应用' },
        order: 10,
      },
      {
        id: 'beta/shared-name',
        storage_key: 'beta-shared-name',
        version: '0.1.0',
        ui_sha256: 'sha-beta',
        origin_url: 'http://beta-shared-name.localhost:17433',
        host_role: 'central',
      },
    ];

    const navLangSpy = vi.spyOn(window.navigator, 'language', 'get').mockReturnValue('zh-CN');
    try {
      const bridge = makeBridge({
        stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'system' }),
        centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
        uiModulesList: vi.fn().mockResolvedValue(uiModules),
        subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
          eventCb = cb;
        }),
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
      await waitFor(() => {
        expect(screen.getByTestId('central-entries-dialog')).toBeInTheDocument();
        expect(screen.getByText('选择一个入口')).toBeInTheDocument();
        expect(screen.getByTestId('central-entry-beta-shared-name')).toBeInTheDocument();
        expect(screen.getByTestId('central-entry-alpha-shared-name')).toBeInTheDocument();
      });
      await waitFor(() => {
        expect(screen.getByTestId('central-entry-alpha-shared-name')).toHaveTextContent('阿尔法应用');
      });
      expect(screen.getByTestId('central-entry-alpha-shared-name')).toHaveTextContent(
        'alpha/shared-name',
      );
      expect(screen.getByTestId('central-entry-alpha-shared-name')).not.toHaveTextContent('Peer');
      expect(screen.getByTestId('central-entry-beta-shared-name')).not.toHaveTextContent('Central');
      expect(screen.getByTestId('central-entry-alpha-shared-name')).not.toHaveTextContent('0.1.0');
      expect(screen.queryByTestId('central-enter-workspace-btn')).not.toBeInTheDocument();
      await user.click(screen.getByTestId('central-entry-beta-shared-name'));

      const betaIframe = await waitFor(() => {
        const el = screen.getByTestId('module-frame-iframe-beta-shared-name') as HTMLIFrameElement;
        expect(el.getAttribute('src')).toBe(
          'http://beta-shared-name.localhost:17433/?v=sha-beta',
        );
        expect(el.getAttribute('sandbox')).toContain('allow-scripts');
        expect(el.getAttribute('sandbox')).not.toContain('allow-top-navigation');
        return el;
      });
      const { sdk: betaSdk } = attachModuleFrameGuest(betaIframe);

      const navState = betaSdk.navigation.getState!()!;
      expect(navState.entries.map((e) => e.moduleId)).toEqual([
        'alpha/shared-name',
        'beta/shared-name',
      ]);
      expect(navState.entries.map((e) => e.label)).toEqual([
        '阿尔法应用',
        'beta/shared-name',
      ]);
      expect(navState.activeModuleId).toBe('beta/shared-name');

    // Navigate to Alpha Peer entry via /m/<encoded-id> over postMessage
    await act(async () => {
      await betaSdk.navigation.navigateApp(`/m/${encodeURIComponent('alpha/shared-name')}`);
    });
    betaSdk.dispose?.();
    const alphaIframe = await waitFor(() => {
      const el = screen.getByTestId('module-frame-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="module-frame-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'http://alpha-shared-name.localhost:41000/?v=sha-alpha',
      );
      return el;
    });
    const { sdk: alphaSdk } = attachModuleFrameGuest(alphaIframe);
    expect(alphaSdk.navigation.getState!()!.activeModuleId).toBe('alpha/shared-name');
    alphaSdk.dispose?.();

    // Re-sync uiModules keeping alpha/shared-name enabled keeps alpha mounted in place
    act(() => {
      eventCb!({ type: 'ui_modules', data: [...uiModules] });
    });
    await waitFor(() => {
      const mainHost = screen.getByTestId('module-frame-host');
      const el = within(mainHost).getByTestId('module-frame-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="module-frame-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'http://alpha-shared-name.localhost:41000/?v=sha-alpha',
      );
    });

    // Disabling alpha/shared-name puts its current URL in 404 without overwriting the URL;
    // re-enabling it mounts the iframe back in-place, and disabling all modules renders 404.
    act(() => {
      eventCb!({ type: 'ui_modules', data: [uiModules[1]] });
    });
    await waitFor(() => {
      expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
      expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
    });

    act(() => {
      eventCb!({ type: 'ui_modules', data: uiModules });
    });
    await waitFor(() => {
      const mainHost = screen.getByTestId('module-frame-host');
      const el = within(mainHost).getByTestId('module-frame-iframe-alpha-shared-name') as HTMLIFrameElement;
      expect(
        el.closest('[data-testid^="module-frame-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
      expect(el.getAttribute('src')).toBe(
        'http://alpha-shared-name.localhost:41000/?v=sha-alpha',
      );
    });

    act(() => {
      eventCb!({ type: 'ui_modules', data: [] });
    });
      await waitFor(() => {
        expect(screen.getByTestId('not-found-screen')).toBeInTheDocument();
        expect(screen.queryByTestId('empty-workspace-screen')).not.toBeInTheDocument();
        expect(screen.queryByTestId('host-ready-screen')).not.toBeInTheDocument();
      });
    } finally {
      navLangSpy.mockRestore();
    }
  });

  it('resolveUiModuleTitle resolves mixed-case BCP-47 tags, base language, title, and id fallbacks', () => {
    expect(
      resolveUiModuleTitle(
        {
          id: 'local/demo',
          title: 'Demo',
          title_i18n: { 'zh-CN': '简体应用', zh: '中文应用' },
        },
        'zh-CN',
      ),
    ).toBe('简体应用');
    expect(
      resolveUiModuleTitle(
        {
          id: 'local/demo',
          title: 'Demo',
          title_i18n: { 'zh-CN': '简体应用', zh: '中文应用' },
        },
        'zh-cn',
      ),
    ).toBe('简体应用');
    expect(
      resolveUiModuleTitle(
        {
          id: 'local/demo',
          title: 'Demo',
          title_i18n: { zh: '中文应用' },
        },
        'zh-TW',
      ),
    ).toBe('中文应用');
    expect(
      resolveUiModuleTitle(
        {
          id: 'local/demo',
          title: 'Demo',
          title_i18n: { zh: '中文应用' },
        },
        'en-US',
      ),
    ).toBe('Demo');
    expect(resolveUiModuleTitle({ id: 'local/demo' }, 'zh-CN')).toBe('local/demo');
  });

  it('opens generic Stained Glass incompatibility Dialog for any incompatible non-ride-std extension', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const modules: ModuleView[] = [
      {
        id: 'local/custom-notes',
        storage_key: 'local_custom-notes',
        version: '0.1.0',
        enabled: true,
        has_wasm: true,
        has_assets: true,
        essential: false,
        order: 1,
        source: { kind: 'oci', reference: 'ghcr.io/acme/custom-notes', digest: 'sha256:' + '0'.repeat(64), config_digest: 'sha256:' + '0'.repeat(64) },
        installed_at: '2026-12-08T00:00:00Z',
        last_error: 'ABI mismatch: notes-ui targets 0.2.0',
      },
    ];
    const bridge = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: false,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: {
          phase: 'error',
          message: 'local/custom-notes ABI mismatch: host expects 0.1.0',
        },
      }),
      modulesList: vi.fn().mockResolvedValue(modules),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
    expect(screen.getByTestId('central-item-__local__')).toHaveTextContent('Update needed');

    await user.click(screen.getByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('module-incompatible-btn-local/custom-notes')).toHaveTextContent(
        'Incompatible',
      );
    });
    expect(screen.queryByTestId('module-incompatible-banner-local/custom-notes')).not.toBeInTheDocument();
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('module-incompatible-btn-local/custom-notes'));
    const dialog = await screen.findByRole('dialog');
    const dialogSurface = dialog.querySelector('[data-slot="dialog-motion"]') as HTMLElement;
    expect(dialogSurface.className).toContain('glass-pane-overlay');
    expect(dialog).toHaveTextContent('local/custom-notes is incompatible');
    expect(dialog).toHaveTextContent('local/custom-notes on this Central is incompatible with this Peer');
    expect(within(dialog).getByTestId('central-open-candidates-upgrade-btn')).toHaveTextContent(
      'Upgrade in Store',
    );
    expect(within(dialog).getByRole('button', { name: 'Retry sync' })).toBeInTheDocument();

    await user.click(within(dialog).getByTestId('central-details-toggle'));
    await waitFor(() => {
      expect(within(dialog).getByTestId('central-sync-detail')).toHaveTextContent(
        'ABI mismatch: notes-ui targets 0.2.0',
      );
    });

    await user.click(within(dialog).getByTestId('central-open-candidates-upgrade-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('candidates-view')).toBeInTheDocument();
    });
  });
});
