import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { BundleView } from '../state/hostTypes';
import { BundleDialogs } from '../components/BundleDialogs';
import { useBundleManager } from '../modules/settings/useBundleManager';
import { DaemonExtensionsSection } from '../screens/daemon/DaemonExtensionsSection';
import { ModuleDetailView } from '../screens/daemon/ModuleDetailView';
import type { HostBridge } from '../state/hostBridge';

function makeBridge() {
  return {
    bundleSetEnabled: vi
      .fn()
      .mockResolvedValue({ id: 'local/demo', version: '0.1.0', enabled: true, pending: [] }),
    bundleVersion: vi
      .fn()
      .mockResolvedValue({ client: { version: '0.1.0' }, daemon: { version: '0.1.0' } }),
  } as unknown as HostBridge;
}

function makeBundle(overrides: Partial<BundleView> = {}): BundleView {
  return {
    id: 'local/demo',
    storage_key: 'local_demo--000000000000',
    version: '0.1.0',
    enabled: true,
    disabled: false,
    provides: ['ghcr.io/sheason2019/ride-api/demo@0.1.0'],
    declared_permissions: [],
    approved_permissions: [],
    pending_permissions: [],
    has_wasm: true,
    has_assets: false,
    essential: false,
    order: 0,
    source: { kind: 'binary' },
    installed_at: '',
    last_error: null,
    ...overrides,
  };
}

function renderExtensions(bundles: BundleView[], bridge: HostBridge = makeBridge(), canRemove = false) {
  const onRefreshBundles = vi.fn().mockResolvedValue(undefined);
  function Harness({ items }: { items: BundleView[] }) {
    const mgr = useBundleManager({ bridge, onRefreshBundles });
    return (
      <>
        <DaemonExtensionsSection
          ready
          bundles={items}
          bundleSync={{ phase: 'ready', module_count: items.length, ui_module_count: 0 }}
          canUpgrade={false}
          canRemove={canRemove}
          actionBusy={false}
          manager={mgr}
          onSelectModule={vi.fn()}
          onRefreshBundles={onRefreshBundles}
          onRetrySync={vi.fn().mockResolvedValue(undefined)}
        />
        <BundleDialogs manager={mgr} />
      </>
    );
  }
  const result = render(
    <RideMotionProvider>
      <ToastProvider>
        <Harness items={bundles} />
      </ToastProvider>
    </RideMotionProvider>,
  );
  return {
    ...result,
    rerenderItems: (next: BundleView[]) =>
      result.rerender(
        <RideMotionProvider>
          <ToastProvider>
            <Harness items={next} />
          </ToastProvider>
        </RideMotionProvider>,
      ),
    onRefreshBundles,
  };
}

describe('Single-module OCI package toggles and approvals', () => {
  it('toggles an individual OCI module package enable/disable and approves pending permissions', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();
    renderExtensions(
      [
        makeBundle({ id: 'local/mod-a', enabled: true }),
        makeBundle({
          id: 'local/mod-b',
          enabled: false,
          pending_permissions: ['host_fs'],
          declared_permissions: ['host_fs'],
        }),
      ],
      bridge,
    );

    const disableBtn = screen.getByRole('button', { name: 'Disable' });
    await user.click(disableBtn);
    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('local/mod-a', false, []);
    });

    await user.click(screen.getByRole('button', { name: 'Approve' }));
    await user.click(screen.getByTestId('bundle-approve-confirm-btn'));
    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('local/mod-b', true, ['host_fs']);
    });
  });

  it('shows error status instead of running when an enabled bundle has last_error', async () => {
    const bridge = makeBridge();
    const brokenBundle = makeBundle({
      id: 'ghcr.io/sheason2019/ride-std-sources',
      last_error:
        'module `ghcr.io/sheason2019/ride-std-sources` init failed: channel not permitted',
    });

    function ErrorHarness({ lang }: { lang: 'zh' | 'en' }) {
      const mgr = useBundleManager({ bridge, onRefreshBundles: vi.fn().mockResolvedValue(undefined) });
      return (
        <ToastProvider>
          <DaemonExtensionsSection
            key={lang}
            ready
            bundles={[brokenBundle]}
            bundleSync={{ phase: 'ready', module_count: 0, ui_module_count: 0 }}
            canUpgrade={false}
            canRemove={false}
            actionBusy={false}
            manager={mgr}
            onSelectModule={vi.fn()}
            onRefreshBundles={vi.fn().mockResolvedValue(undefined)}
            onRetrySync={vi.fn().mockResolvedValue(undefined)}
          />
        </ToastProvider>
      );
    }

    await i18n.changeLanguage('zh');
    const { rerender } = render(<ErrorHarness lang="zh" />);
    const zhLabel = screen.getByText('运行异常');
    const zhStatus = zhLabel.parentElement as HTMLElement;
    expect(zhStatus.className).toContain('text-destructive');
    expect(zhStatus.querySelector('.bg-destructive')).toBeInTheDocument();
    expect(screen.queryByText('运行中')).not.toBeInTheDocument();

    await i18n.changeLanguage('en');
    rerender(<ErrorHarness lang="en" />);
    const enLabel = screen.getByText('error');
    const enStatus = enLabel.parentElement as HTMLElement;
    expect(enStatus.className).toContain('text-destructive');
    expect(screen.queryByText('running')).not.toBeInTheDocument();
  });

  it('shows error toast and refreshes when enabling a bundle transitions enabled=true with last_error', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      bundleSetEnabled: vi.fn().mockResolvedValue({
        id: 'ghcr.io/sheason2019/ride-std-sources',
        version: '0.1.0',
        enabled: true,
        pending: [],
        last_error: 'module `ride-std-sources` init failed: acl denied',
      }),
    } as unknown as HostBridge;
    const { onRefreshBundles } = renderExtensions(
      [makeBundle({ id: 'ghcr.io/sheason2019/ride-std-sources', enabled: false })],
      bridge,
    );

    await user.click(screen.getByRole('button', { name: 'Enable' }));

    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-sources',
        true,
        [],
      );
      expect(onRefreshBundles).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText('module `ride-std-sources` init failed: acl denied')).toBeInTheDocument();
    expect(screen.queryByText('ghcr.io/sheason2019/ride-std-sources is now running')).not.toBeInTheDocument();
    await act(async () => {});
  });

  it('marks outdated state-format modules as incompatible and allows removing them from row and dialog', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      bundleRemove: vi.fn().mockResolvedValue({ removed: 'ghcr.io/sheason2019/ride-std-chat' }),
    } as unknown as HostBridge;
    const outdatedBundle = makeBundle({
      id: 'ghcr.io/sheason2019/ride-std-chat',
      version: '0.1.0',
      enabled: false,
      essential: false,
      last_error:
        '/Users/demo/.ride/modules/chat/state.json: incompatible state format 1, expected 4',
    });

    renderExtensions([outdatedBundle], bridge, true);

    expect(
      screen.getByTestId('bundle-incompatible-btn-ghcr.io/sheason2019/ride-std-chat'),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('bundle-remove-row-btn-ghcr.io/sheason2019/ride-std-chat'),
    ).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Enable' })).not.toBeInTheDocument();

    await user.click(
      screen.getByTestId('bundle-incompatible-btn-ghcr.io/sheason2019/ride-std-chat'),
    );
    expect(await screen.findByTestId('bundle-incompatible-dialog')).toBeInTheDocument();
    await user.click(screen.getByTestId('daemon-remove-incompatible-bundle-btn'));
    expect(await screen.findByTestId('bundle-remove-confirm-btn')).toBeInTheDocument();
    await user.click(screen.getByTestId('bundle-remove-confirm-btn'));

    await waitFor(() => {
      expect(bridge.bundleRemove).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-chat',
        false,
      );
    });
  });

  it('surfaces hidden transitive dependency approvals on explicit meta-modules and detail trees', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      bundleSetEnabled: vi.fn().mockResolvedValue({
        id: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
        version: '0.1.2',
        enabled: true,
        pending: [],
      }),
    } as unknown as HostBridge;

    const meta = makeBundle({
      id: 'ghcr.io/sheason2019/ride-std-ext',
      version: '0.1.2',
      has_wasm: false,
      explicit: true,
      provides: [],
      dependencies: [
        {
          interface: 'ghcr.io/sheason2019/ride-api/dispatch',
          version: '0.1.0',
          default_impl: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
        },
      ],
    });
    const hiddenDep = makeBundle({
      id: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
      version: '0.1.2',
      enabled: false,
      explicit: false,
      provides: ['ghcr.io/sheason2019/ride-api/dispatch@0.1.0'],
      declared_permissions: ['host_fs', 'host_exec'],
      pending_permissions: ['host_fs', 'host_exec'],
    });
    const bundles = [meta, hiddenDep];

    renderExtensions(bundles, bridge);

    const row = screen.getByTestId('daemon-bundle-row-ghcr.io/sheason2019/ride-std-ext');
    expect(row).toHaveTextContent('approval needed');
    await user.click(screen.getByTestId('bundle-approve-row-btn-ghcr.io/sheason2019/ride-std-ext'));

    expect(
      await screen.findByText('Approve ghcr.io/sheason2019/ride-std-ext-dispatch'),
    ).toBeInTheDocument();
    await user.click(screen.getByTestId('bundle-approve-confirm-btn'));

    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-ext-dispatch',
        true,
        ['host_fs', 'host_exec'],
      );
    });

    function DetailHarness() {
      const mgr = useBundleManager({ bridge, onRefreshBundles: vi.fn().mockResolvedValue(undefined) });
      return (
        <TooltipProvider>
          <ModuleDetailView
            bundle={meta}
            allBundles={bundles}
            drillDirection={1}
            incompatibleBundles={new Set()}
            canUpgrade={false}
            canRemove={false}
            actionBusy={false}
            manager={mgr}
            onBack={vi.fn()}
            onSelectModule={vi.fn()}
          />
          <BundleDialogs manager={mgr} />
        </TooltipProvider>
      );
    }
    render(
      <RideMotionProvider>
        <ToastProvider>
          <DetailHarness />
        </ToastProvider>
      </RideMotionProvider>,
    );

    const depItem = screen.getByTestId('module-dep-item-ghcr.io/sheason2019/ride-std-ext-dispatch');
    expect(depItem).toHaveTextContent('approval needed');
    expect(screen.getByTestId('module-approve-dep-btn')).toBeInTheDocument();
  });

  it('keeps ride-std purely safe with zero dangerous permissions and places dispatch under ride-std-ext', () => {
    const cratesDir = path.resolve(import.meta.dirname, '../../../../../..');
    const stdDir = path.join(cratesDir, 'ride-std');
    const extDir = path.join(cratesDir, 'ride-std-ext');

    const readJson = (p: string) => JSON.parse(fs.readFileSync(p, 'utf8')) as {
      id: string;
      essential?: boolean;
      permissions?: { dangerous?: string[] };
      dependencies?: Array<{ interface?: string; default_impl?: string }>;
    };

    const stdMeta = readJson(path.join(stdDir, 'module.json'));
    const stdManifests = [
      stdMeta,
      ...fs
        .readdirSync(stdDir, { withFileTypes: true })
        .filter((d) => d.isDirectory() && d.name.startsWith('ride-std-'))
        .map((d) => readJson(path.join(stdDir, d.name, 'module.json'))),
    ];

    for (const manifest of stdManifests) {
      expect(manifest.permissions?.dangerous ?? [], manifest.id).toEqual([]);
      for (const dep of manifest.dependencies ?? []) {
        expect(dep.interface, manifest.id).not.toBe('ghcr.io/sheason2019/ride-api/dispatch');
        expect(dep.default_impl ?? '', manifest.id).not.toContain('ride-std-ext-');
      }
    }

    const extMeta = readJson(path.join(extDir, 'module.json'));
    expect(extMeta.dependencies).toContainEqual(
      expect.objectContaining({
        interface: 'ghcr.io/sheason2019/ride-api/dispatch',
        default_impl: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
      }),
    );

    const extDispatch = readJson(path.join(extDir, 'ride-std-ext-dispatch/module.json'));
    expect(extDispatch.essential).toBeFalsy();
    expect(extDispatch.permissions?.dangerous).toEqual(['host_fs', 'host_exec', 'host_env']);
  });

  it('renders LIVE badge and live endpoint metadata for live modules', async () => {
    await i18n.changeLanguage('en');
    const liveBundle = makeBundle({
      id: 'local/live-demo',
      version: '0.1.0',
      module_kind: 'live',
      source: {
        kind: 'live',
        url: 'http://127.0.0.1:17440',
      },
    });
    const bridge = makeBridge();
    renderExtensions([liveBundle], bridge);

    expect(screen.getByTestId('bundle-live-badge-local/live-demo')).toHaveTextContent('LIVE');

    function DetailHarness() {
      const mgr = useBundleManager({ bridge, onRefreshBundles: vi.fn().mockResolvedValue(undefined) });
      return (
        <TooltipProvider>
          <ModuleDetailView
            bundle={liveBundle}
            allBundles={[liveBundle]}
            drillDirection={1}
            incompatibleBundles={new Set()}
            canUpgrade={true}
            canRemove={true}
            actionBusy={false}
            manager={mgr}
            onBack={vi.fn()}
            onSelectModule={vi.fn()}
          />
        </TooltipProvider>
      );
    }
    render(
      <RideMotionProvider>
        <ToastProvider>
          <DetailHarness />
        </ToastProvider>
      </RideMotionProvider>,
    );

    expect(screen.getByTestId('module-detail-live-badge')).toHaveTextContent('LIVE');
    const sourceBox = screen.getByTestId('module-detail-live-source');
    expect(sourceBox).toHaveTextContent('http://127.0.0.1:17440');
  });
});
