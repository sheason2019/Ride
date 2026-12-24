import { describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { MemoryRouter } from 'react-router';
import '../i18n';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import { CandidatesView } from '../screens/central/CandidatesView';
import type { HostBridge } from '../state/hostBridge';
import type { CandidateCatalogSnapshot } from '../state/hostTypes';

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
                pending: spec.includes('risky') ? ['host_fs'] : [],
              },
            },
      ),
    })),
    moduleInstallBytes: vi.fn(async () => ({ id: '', version: '0.1.0', enabled: false })),
    moduleSetEnabled: vi.fn(async (id, enabled) => ({ id, version: '0.1.0', enabled })),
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
            summary: 'Needs host_fs',
            version: '0.1.2',
            protocol: '0.1.2',
            category: 'tools',
            tags: ['fs'],
            permissions: ['host_fs'],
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

function renderCandidates(bridge: HostBridge, onRefreshModules = vi.fn(async () => {})) {
  return render(
    <MemoryRouter>
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <CandidatesView
              bridge={bridge}
              drillDirection={1}
              onBack={vi.fn()}
              onRefreshModules={onRefreshModules}
            />
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>
    </MemoryRouter>,
  );
}

describe('CandidatesView OCI store & batch install', () => {
  it('starts empty by default, subscribes via the single section header CTA, and batch-installs selected modules', async () => {
    const user = userEvent.setup();
    const bridge = makeBridge({ sources: [], modules: [] });
    const onRefreshModules = vi.fn(async () => {});
    renderCandidates(bridge, onRefreshModules);

    await waitFor(() => {
      expect(bridge.candidateList).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId('candidates-batch-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('candidates-add-source-btn')).not.toBeInTheDocument();

    await user.click(screen.getByTestId('candidates-sources-add-btn'));
    const input = screen.getByTestId('candidates-subscribe-input');
    await user.type(input, 'ghcr.io/acme/store');
    await user.click(screen.getByTestId('candidates-subscribe-submit-btn'));

    await waitFor(() => {
      expect(bridge.candidateSubscribe).toHaveBeenCalledWith('ghcr.io/acme/store');
      expect(screen.getByTestId('candidate-module-row-ghcr.io/acme/safe-mod')).toBeInTheDocument();
      expect(screen.getByTestId('candidate-module-row-ghcr.io/acme/risky-mod')).toBeInTheDocument();
    });

    await user.click(screen.getByTestId('candidates-select-all-btn'));
    expect(screen.getByTestId('candidates-batch-bar')).toBeInTheDocument();

    await user.click(screen.getByTestId('candidates-batch-install-btn'));
    await waitFor(() => {
      expect(bridge.moduleInstallBatch).toHaveBeenCalledWith([
        'ghcr.io/acme/safe-mod:0.1.2',
        'ghcr.io/acme/risky-mod:0.1.2',
      ]);
      expect(onRefreshModules).toHaveBeenCalledTimes(1);
    });
    expect(screen.queryByTestId('candidates-batch-bar')).not.toBeInTheDocument();
  });

  it('keeps failed batch items selected, renders update version in font-mono, and prunes selection when disabling a source', async () => {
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

    await waitFor(() => {
      expect(screen.getByTestId('candidate-module-select-ghcr.io/acme/ok-mod')).toBeInTheDocument();
    });

    const versionRange = screen.getByTestId('candidate-module-version-range-ghcr.io/acme/ok-mod');
    expect(versionRange).toHaveTextContent('0.1.0 -> 0.1.2');
    expect(versionRange.className).toContain('font-mono');

    await user.click(screen.getByTestId('candidate-module-select-ghcr.io/acme/ok-mod'));
    await user.click(screen.getByTestId('candidate-module-select-ghcr.io/acme/fail-mod'));
    await user.click(screen.getByTestId('candidates-batch-install-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('candidate-module-error-ghcr.io/acme/fail-mod')).toHaveTextContent(
        'network timeout',
      );
    });
    expect(screen.getByTestId('candidates-batch-bar')).toBeInTheDocument();

    // Disabling the source prunes its selected failed item from the batch bar.
    await user.click(
      screen.getByTestId('candidate-source-switch-ghcr.io/acme/store:protocol-0.1.2'),
    );
    await waitFor(() => {
      expect(bridge.candidateSetEnabled).toHaveBeenCalledWith(
        'ghcr.io/acme/store:protocol-0.1.2',
        false,
      );
      expect(screen.queryByTestId('candidates-batch-bar')).not.toBeInTheDocument();
    });

    await user.click(
      screen.getByTestId('candidate-source-expand-ghcr.io/acme/store:protocol-0.1.2'),
    );
    await user.click(
      screen.getByTestId('candidate-source-remove-ghcr.io/acme/store:protocol-0.1.2'),
    );
    await waitFor(() => {
      expect(bridge.candidateUnsubscribe).toHaveBeenCalledWith(
        'ghcr.io/acme/store:protocol-0.1.2',
      );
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
});
