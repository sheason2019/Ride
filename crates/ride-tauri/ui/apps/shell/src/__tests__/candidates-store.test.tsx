import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router';
import '../i18n';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import { CandidatesView } from '../screens/central/CandidatesView';
import type { HostBridge } from '../state/hostBridge';
import type { CandidateCatalogSnapshot, ModuleView } from '../state/hostTypes';

function makeBridge(initial: CandidateCatalogSnapshot): HostBridge {
  let state = structuredClone(initial);
  return {
    stateLoad: vi.fn(async () => ({})),
    statePatch: vi.fn(async () => ({})),
    centralsLoad: vi.fn(async () => ({ centrals: [], current: '', token: '' })),
    bootStatus: vi.fn(async () => ({
      ready: true,
      url: 'tcp/127.0.0.1:17433',
      module_sync: { phase: 'ready' as const, module_count: 0 },
    })),
    centralSwitch: vi.fn(async () => ({
      ready: true,
      url: 'tcp/127.0.0.1:17433',
      module_sync: { phase: 'ready' as const, module_count: 0 },
    })),
    centralForget: vi.fn(async () => []),
    moduleInstallUrl: vi.fn(async (spec) => ({
      id: spec,
      version: '0.1.0',
      enabled: true,
    })),
    moduleInstallBatch: vi.fn(async (specs: string[]) => ({
      succeeded: specs.filter((s) => !s.includes('fail')).length,
      failed: specs.filter((s) => s.includes('fail')).length,
      results: specs.map((spec) =>
        spec.includes('fail')
          ? { spec, error: 'network timeout' }
          : {
              spec,
              report: {
                id: spec.split(':')[0],
                version: '0.1.2',
                installed: true,
                enabled: !spec.includes('risky'),
                pending: spec.includes('risky') ? ['host/kernel:fs'] : [],
              },
            },
      ),
    })),
    moduleInstallBytes: vi.fn(async () => ({ id: '', version: '0.1.0', enabled: false })),
    moduleSetEnabled: vi.fn(async (id, enabled) => ({ id, version: '0.1.0', enabled })),
    moduleRemove: vi.fn(async (id: string) => {
      state = {
        ...state,
        modules: state.modules.map((m) =>
          m.id === id
            ? { ...m, status: 'not_installed' as const, installed_version: undefined }
            : m,
        ),
      };
      return { removed: id };
    }),
    modulesList: vi.fn(async () => []),
    syncModules: vi.fn(async () => ({ phase: 'ready' as const, module_count: 0 })),
    subscribeHostEvents: vi.fn(async () => {}),
    pickModuleArchive: vi.fn(async () => null),
    candidateList: vi.fn(async () => structuredClone(state)),
    candidateSubscribe: vi.fn(async (reference: string) => {
      const src = {
        reference,
        enabled: true,
        name: 'Community Store',
        description: 'Added catalog',
        module_count: 2,
      };
      state = {
        sources: [...state.sources, src],
        modules: [
          ...state.modules,
          {
            id: 'ghcr.io/acme/safe-mod',
            reference: 'ghcr.io/acme/safe-mod:0.1.2',
            name: 'Safe Mod',
            summary: 'Pure sandbox module',
            version: '0.1.2',
            protocol: '0.1.2',
            category: 'core',
            tags: ['safe'],
            permissions: [],
            is_meta: false,
            source_reference: reference,
            source_name: src.name,
            status: 'not_installed',
          },
          {
            id: 'ghcr.io/acme/risky-mod',
            reference: 'ghcr.io/acme/risky-mod:0.1.2',
            name: 'Risky Mod',
            summary: 'Needs host/kernel:fs',
            version: '0.1.2',
            protocol: '0.1.2',
            category: 'tools',
            tags: ['fs'],
            permissions: ['host/kernel:fs'],
            is_meta: false,
            source_reference: reference,
            source_name: src.name,
            status: 'not_installed',
          },
        ],
      };
      return src;
    }),
    candidateUnsubscribe: vi.fn(async (reference: string) => {
      state = {
        sources: state.sources.filter((s) => s.reference !== reference),
        modules: state.modules.filter((m) => m.source_reference !== reference),
      };
      return { removed: reference };
    }),
    candidateSetEnabled: vi.fn(async (reference: string, enabled: boolean) => {
      state = {
        ...state,
        sources: state.sources.map((s) =>
          s.reference === reference ? { ...s, enabled } : s,
        ),
        modules: enabled
          ? state.modules
          : state.modules.filter((m) => m.source_reference !== reference),
      };
      return state.sources.find((s) => s.reference === reference)!;
    }),
    candidateRefresh: vi.fn(async () => structuredClone(state)),
    candidateUpgrade: vi.fn(async () => {
      const updatable = state.modules.filter((m) => m.status === 'update_available');
      state = {
        ...state,
        modules: state.modules.map((m) =>
          m.status === 'update_available'
            ? { ...m, status: 'installed' as const, installed_version: m.version }
            : m,
        ),
      };
      return {
        succeeded: updatable.length,
        failed: 0,
        results: updatable.map((m) => ({
          spec: m.reference,
          report: {
            id: m.id,
            version: m.version,
            installed: true,
            enabled: true,
            pending: [],
          },
        })),
      };
    }),
  };
}

function renderCandidates(
  bridge: HostBridge,
  onRefreshModules = vi.fn(async () => {}),
  installedModules: ModuleView[] = [],
) {
  return render(
    <MemoryRouter>
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <CandidatesView
              bridge={bridge}
              drillDirection={1}
              installedModules={installedModules}
              onBack={vi.fn()}
              onRefreshModules={onRefreshModules}
            />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>
    </MemoryRouter>,
  );
}

describe('CandidatesView OCI store & detail views', () => {
  it('collapses sources by default, adds a subscription inline inside the accordion, and installs a module from its detail page', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({ sources: [], modules: [] });
    const onRefreshModules = vi.fn(async () => {});
    renderCandidates(bridge, onRefreshModules);

    await waitFor(() => {
      expect(bridge.candidateList).toHaveBeenCalledTimes(1);
    });
    const modulesHeader = screen
      .getByTestId('candidates-modules-card')
      .querySelector('[data-slot="glass-section-header"]');
    expect(modulesHeader).toHaveClass('items-center');
    expect(screen.queryByTestId('candidates-sources-body')).not.toBeInTheDocument();
    expect(screen.queryByTestId('candidates-batch-bar')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('candidates-sources-accordion-trigger'));
    await user.click(await screen.findByTestId('candidates-sources-add-btn'));
    const input = screen.getByTestId('candidates-subscribe-input');
    await user.type(input, 'ghcr.io/acme/store');
    await user.click(screen.getByTestId('candidates-subscribe-submit-btn'));

    await waitFor(() => {
      expect(bridge.candidateSubscribe).toHaveBeenCalledWith('ghcr.io/acme/store');
      expect(screen.getByTestId('candidate-module-row-ghcr.io/acme/safe-mod')).toBeInTheDocument();
      expect(screen.getByTestId('candidate-module-row-ghcr.io/acme/risky-mod')).toBeInTheDocument();
    });
    expect(screen.queryByRole('checkbox')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('candidate-module-row-ghcr.io/acme/safe-mod'));
    expect(await screen.findByTestId('candidate-module-detail-view')).toBeInTheDocument();

    await user.click(screen.getByTestId('candidate-module-install-ghcr.io/acme/safe-mod'));
    await waitFor(() => {
      expect(bridge.moduleInstallBatch).toHaveBeenCalledWith(['ghcr.io/acme/safe-mod:0.1.2']);
      expect(onRefreshModules).toHaveBeenCalledTimes(1);
    });
  });

  it('shows update version range in font-mono, surfaces install errors in detail view, and manages sources in CandidateSourceDetailView', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      sources: [
        {
          reference: 'ghcr.io/acme/store:protocol-0.1.2',
          enabled: true,
          name: 'Acme Store',
          module_count: 2,
        },
      ],
      modules: [
        {
          id: 'ghcr.io/acme/ok-mod',
          reference: 'ghcr.io/acme/ok-mod:0.1.2',
          name: 'OK Mod',
          version: '0.1.2',
          protocol: '0.1.2',
          source_reference: 'ghcr.io/acme/store:protocol-0.1.2',
          source_name: 'Acme Store',
          status: 'update_available',
          installed_version: '0.1.0',
        },
        {
          id: 'ghcr.io/acme/fail-mod',
          reference: 'ghcr.io/acme/fail-mod:0.1.2',
          name: 'Fail Mod',
          version: '0.1.2',
          protocol: '0.1.2',
          source_reference: 'ghcr.io/acme/store:protocol-0.1.2',
          source_name: 'Acme Store',
          status: 'not_installed',
        },
      ],
    });
    renderCandidates(bridge);

    const versionRange = await screen.findByTestId(
      'candidate-module-version-range-ghcr.io/acme/ok-mod',
    );
    expect(versionRange).toHaveTextContent('0.1.0 -> 0.1.2');
    expect(versionRange.className).toContain('font-mono');

    await user.click(screen.getByTestId('candidate-module-row-ghcr.io/acme/fail-mod'));
    await user.click(await screen.findByTestId('candidate-module-install-ghcr.io/acme/fail-mod'));

    await waitFor(() => {
      expect(screen.getByTestId('candidate-module-detail-error')).toHaveTextContent(
        'network timeout',
      );
    });

    await user.click(screen.getByTestId('candidate-module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('candidate-module-error-ghcr.io/acme/fail-mod')).toHaveTextContent(
        'network timeout',
      );
    });

    await user.click(screen.getByTestId('candidates-sources-accordion-trigger'));
    await user.click(
      await screen.findByTestId('candidate-source-open-ghcr.io/acme/store:protocol-0.1.2'),
    );
    expect(await screen.findByTestId('candidate-source-detail-view')).toBeInTheDocument();

    await user.click(screen.getByTestId('candidate-source-detail-toggle-btn'));
    await waitFor(() => {
      expect(bridge.candidateSetEnabled).toHaveBeenCalledWith(
        'ghcr.io/acme/store:protocol-0.1.2',
        false,
      );
    });

    await user.click(
      screen.getByTestId('candidate-source-remove-ghcr.io/acme/store:protocol-0.1.2'),
    );
    await waitFor(() => {
      expect(bridge.candidateUnsubscribe).toHaveBeenCalledWith(
        'ghcr.io/acme/store:protocol-0.1.2',
      );
      expect(screen.getByTestId('candidates-view')).toBeInTheDocument();
    });
  });

  it('upgrades all update_available modules from the catalog via the single Update all CTA', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      sources: [
        {
          reference: 'ghcr.io/acme/store:protocol-0.1.2',
          enabled: true,
          name: 'Acme Store',
          module_count: 1,
        },
      ],
      modules: [
        {
          id: 'ghcr.io/acme/ok-mod',
          reference: 'ghcr.io/acme/ok-mod:0.1.2',
          name: 'OK Mod',
          version: '0.1.2',
          protocol: '0.1.2',
          source_reference: 'ghcr.io/acme/store:protocol-0.1.2',
          source_name: 'Acme Store',
          status: 'update_available',
          installed_version: '0.1.0',
        },
      ],
    });
    const onRefreshModules = vi.fn(async () => {});
    renderCandidates(bridge, onRefreshModules);

    const upgradeAllBtn = await screen.findByTestId('candidates-upgrade-all-btn');
    await user.click(upgradeAllBtn);

    await waitFor(() => {
      expect(bridge.candidateUpgrade).toHaveBeenCalledWith(false);
      expect(onRefreshModules).toHaveBeenCalledTimes(1);
      expect(screen.queryByTestId('candidates-upgrade-all-btn')).not.toBeInTheDocument();
    });
  });

  it('pins installed modules to the top with plain-text status and removes them via detail dialog', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({
      sources: [
        {
          reference: 'ghcr.io/acme/store:protocol-0.1.2',
          enabled: true,
          name: 'Acme Store',
          module_count: 3,
        },
      ],
      modules: [
        {
          id: 'ghcr.io/acme/fresh-mod',
          reference: 'ghcr.io/acme/fresh-mod:0.1.2',
          name: 'Fresh Mod',
          version: '0.1.2',
          protocol: '0.1.2',
          source_reference: 'ghcr.io/acme/store:protocol-0.1.2',
          source_name: 'Acme Store',
          status: 'not_installed',
        },
        {
          id: 'ghcr.io/acme/incompatible-mod',
          reference: 'ghcr.io/acme/incompatible-mod:0.2.0',
          name: 'Incompatible Mod',
          version: '0.2.0',
          protocol: '0.2.0',
          source_reference: 'ghcr.io/acme/store:protocol-0.1.2',
          source_name: 'Acme Store',
          status: 'incompatible',
        },
        {
          id: 'ghcr.io/acme/installed-mod',
          reference: 'ghcr.io/acme/installed-mod:0.1.2',
          name: 'Installed Mod',
          version: '0.1.2',
          protocol: '0.1.2',
          source_reference: 'ghcr.io/acme/store:protocol-0.1.2',
          source_name: 'Acme Store',
          status: 'installed',
          installed_version: '0.1.2',
        },
      ],
    });
    const onRefreshModules = vi.fn(async () => {});
    renderCandidates(bridge, onRefreshModules);

    const installedTag = await screen.findByTestId(
      'candidate-module-installed-ghcr.io/acme/installed-mod',
    );
    expect(installedTag.className).not.toMatch(/\bbg-/);
    expect(
      screen.getByTestId('candidate-module-incompatible-ghcr.io/acme/incompatible-mod'),
    ).toBeInTheDocument();

    const rows = screen
      .getByTestId('candidates-modules-card')
      .querySelectorAll('[data-testid^="candidate-module-row-"]');
    expect(Array.from(rows).map((el) => el.getAttribute('data-testid'))).toEqual([
      'candidate-module-row-ghcr.io/acme/installed-mod',
      'candidate-module-row-ghcr.io/acme/fresh-mod',
      'candidate-module-row-ghcr.io/acme/incompatible-mod',
    ]);

    await user.click(screen.getByTestId('candidate-module-row-ghcr.io/acme/installed-mod'));
    await user.click(await screen.findByTestId('candidate-module-remove-ghcr.io/acme/installed-mod'));
    await user.click(await screen.findByTestId('candidate-module-remove-confirm-btn'));

    await waitFor(() => {
      expect(bridge.moduleRemove).toHaveBeenCalledWith('ghcr.io/acme/installed-mod', false);
      expect(onRefreshModules).toHaveBeenCalledTimes(1);
    });
  });
});
