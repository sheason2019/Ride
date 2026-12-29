import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter, Route, Routes } from 'react-router';
import '../i18n';
import i18n from '../i18n';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import { CentralScreen } from '../screens/CentralScreen';
import type { HostBridge } from '../state/hostBridge';
import type { AboutReport } from '../state/hostTypes';

function makeAboutReport(isRemoteCentral = false): AboutReport {
  return {
    app_license: 'MIT OR Apache-2.0',
    peer: {
      version: '0.1.2-dev.5',
      protocol: '0.1.2',
      git_sha: 'd69a383f',
      build_time: '2026-12-28T03:00:00Z',
    },
    central: {
      url: isRemoteCentral ? 'https://central.example.com' : 'http://127.0.0.1:17433',
      is_remote: isRemoteCentral,
      version: '0.1.2-dev.5',
      protocol: '0.1.2',
      git_sha: 'd69a383f',
      build_time: '2026-12-28T03:00:00Z',
    },
    sources: [
      {
        id: 'host/tauri',
        kind: 'host',
        version: '0.1.2-dev.5',
        license: 'MIT OR Apache-2.0',
        dependency_count: 2,
      },
      {
        id: 'local/demo-mod',
        kind: 'module',
        version: '0.2.0',
        license: 'MIT',
        dependency_count: 1,
      },
      {
        id: 'local/license-only-mod',
        kind: 'module',
        version: '0.1.0',
        license: 'Apache-2.0',
        dependency_count: 0,
      },
    ],
    license_groups: [
      {
        license: 'MIT OR Apache-2.0',
        spdx_ids: ['MIT', 'Apache-2.0'],
        dependencies: [
          {
            name: 'serde',
            version: '1.0.228',
            license: 'MIT OR Apache-2.0',
            ecosystems: ['cargo'],
            repository: 'https://github.com/serde-rs/serde',
            authors: 'Erick Tryzelaar, David Tolnay',
            used_by: ['host/tauri'],
          },
          {
            name: 'tokio',
            version: '1.52.3',
            license: 'MIT OR Apache-2.0',
            ecosystems: ['cargo'],
            used_by: ['host/tauri'],
          },
        ],
      },
      {
        license: 'ISC',
        spdx_ids: ['ISC'],
        dependencies: [
          {
            name: 'demo-isc-pkg',
            version: '1.2.3',
            license: 'ISC',
            ecosystems: ['npm'],
            notices: ['Bundled by demo module'],
            used_by: ['local/demo-mod'],
          },
        ],
      },
    ],
    license_texts: {
      MIT: 'MIT License\nPermission is hereby granted...',
      'Apache-2.0': 'Apache License\nVersion 2.0, January 2004',
      ISC: 'The ISC License\nPermission to use, copy, modify...',
    },
    total_dependencies: 3,
    warnings: [{ source: 'local/broken', message: 'invalid JSON reply' }],
  };
}

function renderCentral(bridge: HostBridge, initialPath = '/central') {
  return render(
    <RideMotionProvider>
      <ToastProvider>
        <TooltipProvider>
          <MemoryRouter initialEntries={[initialPath]}>
            <Routes>
              <Route
                path="*"
                element={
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
                    moduleSync={{ phase: 'ready', module_count: 0, ui_module_count: 0 }}
                    error={null}
                    theme="light"
                    locale="zh"
                    onChangeTheme={vi.fn()}
                    onChangeLocale={vi.fn()}
                    onRetryBoot={vi.fn().mockResolvedValue(undefined)}
                    onRetrySync={vi.fn().mockResolvedValue(undefined)}
                    onSwitchCentral={vi.fn().mockResolvedValue(null)}
                    onForgetCentral={vi.fn().mockResolvedValue(undefined)}
                    onRefreshModules={vi.fn().mockResolvedValue(undefined)}
                    onOpenEntry={vi.fn()}
                  />
                }
              />
            </Routes>
          </MemoryRouter>
        </TooltipProvider>
      </ToastProvider>
    </RideMotionProvider>,
  );
}

describe('AboutView & Settings entry', () => {
  it('opens /central/about from plain "关于" entry, renders Hero + module-grouped deps, opens license dialog, filters, and navigates back', async () => {
    await i18n.changeLanguage('zh');
    const aboutInfo = vi.fn().mockResolvedValue(makeAboutReport(false));
    const bridge = {
      aboutInfo,
      modulesList: vi.fn().mockResolvedValue([]),
      syncModules: vi.fn(),
    } as unknown as HostBridge;

    const user = userEvent.setup();
    renderCentral(bridge, '/central');

    await user.click(screen.getByTestId('central-settings-btn'));
    const openBtn = await screen.findByTestId('settings-open-about-btn');
    expect(openBtn).toHaveTextContent(/^关于$/);
    expect(openBtn.textContent).not.toContain('开源协议');
    await user.click(openBtn);

    await waitFor(() => {
      expect(screen.getByTestId('about-view')).toBeInTheDocument();
    });
    expect(aboutInfo).toHaveBeenCalledTimes(1);

    // Section 1: Hero, version, GitHub link (local central hidden)
    const hero = screen.getByTestId('about-hero-section');
    expect(hero.querySelector('img[src="/apple-touch-icon.png"]')).not.toBeNull();
    expect(screen.getByTestId('about-peer-build')).toHaveTextContent('v0.1.2-dev.5 (d69a383f)');
    expect(screen.queryByTestId('about-central-build')).not.toBeInTheDocument();
    expect(screen.getByTestId('about-github-link')).toHaveAttribute(
      'href',
      'https://github.com/sheason2019/ride',
    );

    // Section 2: module-grouped collapsible rows, collapsed by default; license-only modules show static row
    expect(screen.getByTestId('about-warnings-banner')).toHaveTextContent('local/broken');
    const hostToggle = screen.getByTestId('about-module-toggle-host%2Ftauri');
    const modToggle = screen.getByTestId('about-module-toggle-local%2Fdemo-mod');
    expect(hostToggle).toHaveAttribute('aria-expanded', 'false');
    expect(modToggle).toHaveAttribute('aria-expanded', 'false');
    const modLicenseBtn = screen.getByTestId('about-source-license-local%2Fdemo-mod');
    const modChevron = screen.getByTestId('about-module-chevron-local%2Fdemo-mod');
    expect(modLicenseBtn).toHaveTextContent('MIT');
    expect(
      modLicenseBtn.compareDocumentPosition(modChevron) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(screen.getByTestId('about-module-static-local%2Flicense-only-mod')).toBeInTheDocument();
    expect(screen.getByTestId('about-source-license-local%2Flicense-only-mod')).toHaveTextContent(
      'Apache-2.0',
    );
    expect(screen.queryByText('serde')).not.toBeInTheDocument();
    expect(screen.queryByText('demo-isc-pkg')).not.toBeInTheDocument();

    // Clicking the module's license badge opens its license dialog without expanding the row
    await user.click(modLicenseBtn);
    expect(await screen.findByTestId('about-license-text-MIT')).toHaveTextContent('MIT License');
    expect(modToggle).toHaveAttribute('aria-expanded', 'false');
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByTestId('about-license-text-MIT')).not.toBeInTheDocument();
    });

    // Expand module row and inspect license dialog
    await user.click(modToggle);
    expect(await screen.findByText('demo-isc-pkg')).toBeInTheDocument();
    expect(screen.queryByText('serde')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('about-dep-license-local%2Fdemo-mod-demo-isc-pkg'));
    expect(await screen.findByTestId('about-license-text-ISC')).toHaveTextContent(
      'The ISC License',
    );
    await user.keyboard('{Escape}');
    await waitFor(() => {
      expect(screen.queryByTestId('about-license-text-ISC')).not.toBeInTheDocument();
    });

    // Search filters to matching module and auto-expands it
    await user.type(screen.getByTestId('about-search-input'), 'serde');
    expect(await screen.findByText('serde')).toBeInTheDocument();
    expect(screen.queryByTestId('about-module-toggle-local%2Fdemo-mod')).not.toBeInTheDocument();

    // Navigate back to central list
    await user.click(screen.getByTestId('about-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });
  });

  it('shows remote Central build row when connected to a remote Central', async () => {
    await i18n.changeLanguage('zh');
    const aboutInfo = vi.fn().mockResolvedValue(makeAboutReport(true));
    const bridge = {
      aboutInfo,
      modulesList: vi.fn().mockResolvedValue([]),
      syncModules: vi.fn(),
    } as unknown as HostBridge;

    renderCentral(bridge, '/central/about');

    expect(await screen.findByTestId('about-central-build')).toHaveTextContent(
      'v0.1.2-dev.5 (d69a383f)',
    );
    expect(screen.getByText('https://central.example.com')).toBeInTheDocument();
  });
});
