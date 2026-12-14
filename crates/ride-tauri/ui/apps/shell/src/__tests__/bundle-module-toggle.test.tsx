import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { RideMotionProvider, ToastProvider } from '@ride/ui';
import type { BundleView } from '@ride/sdk';
import { BundleDialogs } from '../components/BundleDialogs';
import { BundleModuleSwitchList } from '../components/BundleManagement';
import { useBundleManager } from '../modules/settings/useBundleManager';
import { DaemonExtensionsSection } from '../screens/daemon/DaemonExtensionsSection';
import type { HostBridge } from '../state/hostBridge';

function makeBridge() {
  return {
    bundleSetModuleEnabled: vi
      .fn()
      .mockResolvedValue({ name: 'demo', version: '0.1.0', enabled: true, pending: {} }),
    bundleVersion: vi
      .fn()
      .mockResolvedValue({ client: { version: '0.1.0' }, daemon: { version: '0.1.0' } }),
  } as unknown as HostBridge;
}

function makeBundle(overrides: Partial<BundleView> = {}): BundleView {
  return {
    name: 'demo',
    version: '0.1.0',
    enabled: true,
    pending_modules: {},
    modules: ['mod-a', 'mod-b'],
    disabled_modules: ['mod-b'],
    module_views: [
      {
        name: 'mod-a',
        target: 'kernel',
        enabled: true,
        disabled: false,
        declared: [],
        approved: [],
        pending: [],
        has_wasm: true,
        has_ui: false,
        has_tui: false,
      },
      {
        name: 'mod-b',
        target: 'client',
        enabled: false,
        disabled: true,
        declared: [],
        approved: [],
        pending: [],
        has_wasm: false,
        has_ui: true,
        has_tui: true,
      },
    ],
    essential: false,
    order: 0,
    source: null,
    installed_at: '',
    last_error: null,
    ...overrides,
  };
}

function renderSwitches(bundles: BundleView[], bridge: HostBridge = makeBridge()) {
  const onRefreshBundles = vi.fn().mockResolvedValue(undefined);
  function SwitchHarness({ items }: { items: BundleView[] }) {
    const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
    return (
      <ToastProvider>
        <div data-testid="bundle-module-switches-harness">
          {items.map((bundle) => (
            <BundleModuleSwitchList key={bundle.name} bundle={bundle} manager={mgr} />
          ))}
        </div>
      </ToastProvider>
    );
  }
  const result = render(<SwitchHarness items={bundles} />);
  return {
    ...result,
    rerenderItems: (next: BundleView[]) => result.rerender(<SwitchHarness items={next} />),
    onRefreshBundles,
  };
}

describe('BundleModuleSwitchList module-level switches', () => {
  it('draws each module toggle from its own state and calls the bridge per module', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();
    renderSwitches([makeBundle()], bridge);

    const modA = screen.getByRole('switch', { name: 'Toggle mod-a' });
    const modB = screen.getByRole('switch', { name: 'Toggle mod-b' });
    expect(modA).toHaveAttribute('aria-checked', 'true');
    expect(modB).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByText('Kernel')).toBeInTheDocument();
    expect(screen.getByText('Client')).toBeInTheDocument();
    expect(screen.getByText('UI')).toBeInTheDocument();
    expect(screen.getByText('TUI')).toBeInTheDocument();
    expect(screen.getByText(/Modules run independently/)).toBeInTheDocument();

    await user.click(modB);
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith('demo', 'mod-b', true, []);
    });
    await user.click(modA);
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith('demo', 'mod-a', false, []);
    });
  });

  it('follows a fresh bundles listing without a page reload', async () => {
    await i18n.changeLanguage('en');
    const bridge = makeBridge();
    const { rerenderItems } = renderSwitches([makeBundle()], bridge);
    expect(screen.getByRole('switch', { name: 'Toggle mod-b' })).toHaveAttribute(
      'aria-checked',
      'false',
    );

    rerenderItems([
      makeBundle({
        disabled_modules: [],
        module_views: [
          {
            name: 'mod-a',
            target: 'kernel',
            enabled: true,
            has_wasm: true,
            has_ui: false,
            has_tui: false,
          },
          {
            name: 'mod-b',
            target: 'client',
            enabled: true,
            has_wasm: false,
            has_ui: true,
            has_tui: true,
          },
        ],
      }),
    ]);
    expect(screen.getByRole('switch', { name: 'Toggle mod-b' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
  });

  it('never locks a module switch for an essential bundle', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();
    renderSwitches([makeBundle({ essential: true })], bridge);

    const modA = screen.getByRole('switch', { name: 'Toggle mod-a' });
    expect(modA).not.toHaveAttribute('aria-disabled', 'true');
    await user.click(modA);
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith('demo', 'mod-a', false, []);
    });
  });

  it('keeps sibling module switches interactive when another module is pending, and approves pending modules inline', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      bundleSetEnabled: vi
        .fn()
        .mockResolvedValue({ name: 'split-demo', version: '0.1.0', enabled: true, pending: {} }),
    } as unknown as HostBridge;
    const onRefreshBundles = vi.fn().mockResolvedValue(undefined);
    const splitBundle = makeBundle({
      name: 'split-demo',
      enabled: true,
      pending_modules: { 'mod-b': ['host_fs'] },
      module_views: [
        {
          name: 'mod-a',
          target: 'kernel',
          enabled: true,
          disabled: false,
          declared: [],
          approved: [],
          pending: [],
          has_wasm: true,
          has_ui: false,
          has_tui: false,
        },
        {
          name: 'mod-b',
          target: 'client',
          enabled: false,
          disabled: false,
          declared: ['host_fs'],
          approved: [],
          pending: ['host_fs'],
          has_wasm: false,
          has_ui: true,
          has_tui: false,
        },
      ],
    });

    function SplitHarness() {
      const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
      return (
        <RideMotionProvider>
          <ToastProvider>
            <DaemonExtensionsSection
              ready
              bundles={[splitBundle]}
              bundleSync={{ phase: 'ready', module_count: 1, ui_module_count: 0 }}
              canUpgrade={false}
              canRemove={false}
              actionBusy={false}
              manager={mgr}
              onRefreshBundles={onRefreshBundles}
              onRetrySync={vi.fn().mockResolvedValue(undefined)}
            />
            <BundleDialogs manager={mgr} />
          </ToastProvider>
        </RideMotionProvider>
      );
    }

    render(<SplitHarness />);
    await user.click(screen.getByTestId('daemon-bundle-toggle-split-demo'));

    const modA = screen.getByRole('switch', { name: 'Toggle mod-a' });
    const modB = screen.getByRole('switch', { name: 'Toggle mod-b' });
    expect(modA).not.toHaveAttribute('aria-disabled', 'true');
    expect(modB).not.toHaveAttribute('aria-disabled', 'true');
    expect(screen.getByTestId('bundle-module-approve-mod-b')).toBeInTheDocument();

    // Toggling off mod-a works independently even while mod-b awaits approval.
    await user.click(modA);
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith('split-demo', 'mod-a', false, []);
    });

    // Clicking mod-b's inline approve button opens the single-module approval dialog.
    await user.click(screen.getByTestId('bundle-module-approve-mod-b'));
    expect(await screen.findByTestId('approval-module-mod-b')).toBeInTheDocument();
    await user.click(screen.getByTestId('bundle-approve-confirm-btn'));
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith(
        'split-demo',
        'mod-b',
        true,
        ['host_fs'],
      );
    });
  });

  it('allows selective per-module approval inside the bundle approval dialog', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      bundleSetEnabled: vi
        .fn()
        .mockResolvedValue({ name: 'multi-risk', version: '0.1.0', enabled: true, pending: {} }),
    } as unknown as HostBridge;
    const onRefreshBundles = vi.fn().mockResolvedValue(undefined);
    const multiRisk = makeBundle({
      name: 'multi-risk',
      enabled: false,
      pending_modules: {
        'mod-a': ['host_fs'],
        'mod-b': ['host_net'],
      },
      module_views: [
        {
          name: 'mod-a',
          target: 'kernel',
          enabled: false,
          declared: ['host_fs'],
          approved: [],
          pending: ['host_fs'],
          has_wasm: true,
          has_ui: false,
          has_tui: false,
        },
        {
          name: 'mod-b',
          target: 'client',
          enabled: false,
          declared: ['host_net'],
          approved: [],
          pending: ['host_net'],
          has_wasm: false,
          has_ui: true,
          has_tui: false,
        },
      ],
    });

    function MultiApproveHarness() {
      const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
      return (
        <RideMotionProvider>
          <ToastProvider>
            <DaemonExtensionsSection
              ready
              bundles={[multiRisk]}
              bundleSync={{ phase: 'ready', module_count: 0, ui_module_count: 0 }}
              canUpgrade={false}
              canRemove={false}
              actionBusy={false}
              manager={mgr}
              onRefreshBundles={onRefreshBundles}
              onRetrySync={vi.fn().mockResolvedValue(undefined)}
            />
            <BundleDialogs manager={mgr} />
          </ToastProvider>
        </RideMotionProvider>
      );
    }

    render(<MultiApproveHarness />);
    await user.click(screen.getByRole('button', { name: 'Approve' }));
    expect(await screen.findByTestId('approval-module-mod-a')).toBeInTheDocument();
    expect(screen.getByTestId('approval-module-mod-b')).toBeInTheDocument();

    // Uncheck mod-b in the grouped approval dialog so only mod-a is approved.
    await user.click(screen.getByRole('switch', { name: 'Toggle mod-b' }));
    await user.click(screen.getByTestId('bundle-approve-confirm-btn'));
    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('multi-risk', true, {
        'mod-a': ['host_fs'],
      });
    });
  });

  it('falls back to module names when a listing carries no module views', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();
    renderSwitches([makeBundle({ module_views: undefined })], bridge);

    const modB = screen.getByRole('switch', { name: 'Toggle mod-b' });
    expect(modB).toHaveAttribute('aria-checked', 'false');
    await user.click(modB);
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith('demo', 'mod-b', true, []);
    });
  });

  it('exposes the same module switches in the daemon detail expanded row so a no-route state can recover from Tier-1', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();
    const onRefreshBundles = vi.fn().mockResolvedValue(undefined);

    function DetailHarness({ bundles }: { bundles: BundleView[] }) {
      const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
      return (
        <ToastProvider>
          <DaemonExtensionsSection
            ready
            bundles={bundles}
            bundleSync={{ phase: 'ready', module_count: 1, ui_module_count: 0 }}
            canUpgrade={false}
            canRemove={false}
            actionBusy={false}
            manager={mgr}
            onRefreshBundles={onRefreshBundles}
            onRetrySync={vi.fn().mockResolvedValue(undefined)}
          />
        </ToastProvider>
      );
    }

    const { rerender } = render(<DetailHarness bundles={[makeBundle()]} />);
    await user.click(screen.getByTestId('daemon-bundle-toggle-demo'));

    const modB = await screen.findByRole('switch', { name: 'Toggle mod-b' });
    expect(modB).toHaveAttribute('aria-checked', 'false');
    expect(screen.getByRole('switch', { name: 'Toggle mod-a' })).toHaveAttribute(
      'aria-checked',
      'true',
    );

    await user.click(modB);
    await waitFor(() => {
      expect(bridge.bundleSetModuleEnabled).toHaveBeenCalledWith('demo', 'mod-b', true, []);
    });

    // A fresh listing flows back into the same switches without a reload.
    rerender(
      <DetailHarness
        bundles={[
          makeBundle({
            disabled_modules: [],
            module_views: [
              {
                name: 'mod-a',
                target: 'kernel',
                enabled: true,
                has_wasm: true,
                has_ui: false,
                has_tui: false,
              },
              {
                name: 'mod-b',
                target: 'client',
                enabled: true,
                has_wasm: false,
                has_ui: true,
                has_tui: true,
              },
            ],
          }),
        ]}
      />,
    );
    expect(screen.getByRole('switch', { name: 'Toggle mod-b' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
  });

  it('shows error status instead of running when an enabled bundle has last_error', async () => {
    const bridge = makeBridge();
    const onRefreshBundles = vi.fn().mockResolvedValue(undefined);
    const brokenBundle = makeBundle({
      name: 'ride-std',
      last_error:
        'module `ride-std-sources` init failed: module `ride-std::ride-std-sources` is not permitted to emit on channel `ride-std::core::ext-config`',
    });

    function ErrorHarness({ lang }: { lang: 'zh' | 'en' }) {
      const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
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
            onRefreshBundles={onRefreshBundles}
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
        name: 'ride-std',
        version: '0.1.0',
        enabled: true,
        pending: {},
        last_error: 'module `ride-std-sources` init failed: acl denied',
      }),
    } as unknown as HostBridge;
    const onRefreshBundles = vi.fn().mockResolvedValue(undefined);

    function ToggleInner() {
      const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
      return (
        <DaemonExtensionsSection
          ready
          bundles={[makeBundle({ name: 'ride-std', enabled: false })]}
          bundleSync={{ phase: 'ready', module_count: 0, ui_module_count: 0 }}
          canUpgrade={false}
          canRemove={false}
          actionBusy={false}
          manager={mgr}
          onRefreshBundles={onRefreshBundles}
          onRetrySync={vi.fn().mockResolvedValue(undefined)}
        />
      );
    }

    render(
      <RideMotionProvider>
        <ToastProvider>
          <ToggleInner />
        </ToastProvider>
      </RideMotionProvider>,
    );
    await user.click(screen.getByRole('button', { name: 'Enable' }));

    await waitFor(() => {
      expect(bridge.bundleSetEnabled).toHaveBeenCalledWith('ride-std', true, {});
      expect(onRefreshBundles).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText('module `ride-std-sources` init failed: acl denied')).toBeInTheDocument();
    expect(screen.queryByText('ride-std is now running')).not.toBeInTheDocument();
    await act(async () => {});
  });

  it('marks outdated state-format bundles as incompatible and allows removing them from row and dialog', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      bundleRemove: vi.fn().mockResolvedValue({ removed: 'ride-std' }),
    } as unknown as HostBridge;
    const onRefreshBundles = vi.fn().mockResolvedValue(undefined);
    const outdatedBundle = makeBundle({
      name: 'ride-std',
      version: '0.1.0',
      enabled: false,
      modules: [],
      module_views: [],
      essential: false,
      last_error:
        '/Users/demo/.ride/bundles/ride-std/state.json: incompatible state format 1, expected 2 (outdated bundle record; remove or reinstall this bundle)',
    });

    function OutdatedHarness() {
      const mgr = useBundleManager({ bridge, uiModules: [], onRefreshBundles });
      return (
        <RideMotionProvider>
          <ToastProvider>
            <DaemonExtensionsSection
              ready
              bundles={[outdatedBundle]}
              bundleSync={{ phase: 'ready', module_count: 0, ui_module_count: 0 }}
              canUpgrade={false}
              canRemove
              actionBusy={false}
              manager={mgr}
              onRefreshBundles={onRefreshBundles}
              onRetrySync={vi.fn().mockResolvedValue(undefined)}
            />
            <BundleDialogs manager={mgr} />
          </ToastProvider>
        </RideMotionProvider>
      );
    }

    render(<OutdatedHarness />);

    expect(screen.getByTestId('bundle-incompatible-btn-ride-std')).toBeInTheDocument();
    expect(screen.getByTestId('bundle-remove-row-btn-ride-std')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: 'Enable' })).not.toBeInTheDocument();

    await user.click(screen.getByTestId('bundle-incompatible-btn-ride-std'));
    expect(await screen.findByTestId('bundle-incompatible-dialog')).toBeInTheDocument();
    await user.click(screen.getByTestId('daemon-remove-incompatible-bundle-btn'));
    expect(await screen.findByTestId('bundle-remove-confirm-btn')).toBeInTheDocument();
    await user.click(screen.getByTestId('bundle-remove-confirm-btn'));

    await waitFor(() => {
      expect(bridge.bundleRemove).toHaveBeenCalledWith('ride-std', false);
    });
  });
});
