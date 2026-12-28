import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { ModuleView } from '../state/hostTypes';
import { ModuleDialogs } from '../components/ModuleDialogs';
import { useModuleManager } from '../state/useModuleManager';
import { CentralExtensionsSection } from '../screens/central/CentralExtensionsSection';
import { ModuleDetailView } from '../screens/central/ModuleDetailView';
import type { HostBridge } from '../state/hostBridge';

function makeBridge() {
  return {
    moduleSetEnabled: vi
      .fn()
      .mockResolvedValue({ id: 'local/demo', version: '0.1.0', enabled: true, pending: [] }),
    moduleVersion: vi
      .fn()
      .mockResolvedValue({ peer: { version: '0.1.0' }, central: { version: '0.1.0' } }),
  } as unknown as HostBridge;
}

function makeModule(overrides: Partial<ModuleView> = {}): ModuleView {
  return {
    id: 'local/demo',
    storage_key: 'local_demo--000000000000',
    version: '0.1.0',
    enabled: true,
    disabled: false,
    defined_permissions: [],
    required_permissions: [],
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

function renderExtensions(modules: ModuleView[], bridge: HostBridge = makeBridge(), canRemove = false) {
  const onRefreshModules = vi.fn().mockResolvedValue(undefined);
  function Harness({ items }: { items: ModuleView[] }) {
    const mgr = useModuleManager({ bridge, onRefreshModules });
    return (
      <>
        <CentralExtensionsSection
          ready
          modules={items}
          moduleSync={{ phase: 'ready', module_count: items.length, ui_module_count: 0 }}
          canRemove={canRemove}
          actionBusy={false}
          manager={mgr}
          onSelectModule={vi.fn()}
          onRetrySync={vi.fn().mockResolvedValue(undefined)}
        />
        <ModuleDialogs manager={mgr} />
      </>
    );
  }
  const result = render(
    <RideMotionProvider>
      <ToastProvider>
        <Harness items={modules} />
      </ToastProvider>
    </RideMotionProvider>,
  );
  return {
    ...result,
    rerenderItems: (next: ModuleView[]) =>
      result.rerender(
        <RideMotionProvider>
          <ToastProvider>
            <Harness items={next} />
          </ToastProvider>
        </RideMotionProvider>,
      ),
    onRefreshModules,
  };
}

describe('Single-module OCI package toggles and approvals', () => {
  it('toggles an individual OCI module package via context menu and approves pending permissions', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge();
    renderExtensions(
      [
        makeModule({ id: 'local/mod-a', enabled: true }),
        makeModule({
          id: 'local/mod-b',
          enabled: false,
          pending_permissions: ['kernel/host/fs'],
          required_permissions: [
            {
              permission: 'kernel/host/fs',
              provider: 'host/kernel',
              description: 'Read and write host filesystem',
              default_permission: 'approve',
              pending: true,
            },
          ],
        }),
      ],
      bridge,
    );

    expect(screen.queryByRole('button', { name: 'Disable' })).not.toBeInTheDocument();
    fireEvent.contextMenu(screen.getByTestId('central-module-row-local/mod-a'));
    await user.click(await screen.findByTestId('module-context-toggle-local/mod-a'));
    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith('local/mod-a', false, []);
    });

    await user.click(screen.getByRole('button', { name: 'Approve' }));
    await user.click(screen.getByTestId('module-approve-confirm-btn'));
    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith('local/mod-b', true, ['kernel/host/fs']);
    });
  });

  it('shows destructive status dot instead of running when an enabled module has last_error', async () => {
    const bridge = makeBridge();
    const brokenModule = makeModule({
      id: 'ghcr.io/sheason2019/ride-std-sources',
      last_error:
        'module `ghcr.io/sheason2019/ride-std-sources` init failed: channel not permitted',
    });

    function ErrorHarness({ lang }: { lang: 'zh' | 'en' }) {
      const mgr = useModuleManager({ bridge, onRefreshModules: vi.fn().mockResolvedValue(undefined) });
      return (
        <ToastProvider>
          <CentralExtensionsSection
            key={lang}
            ready
            modules={[brokenModule]}
            moduleSync={{ phase: 'ready', module_count: 0, ui_module_count: 0 }}
            canRemove={false}
            actionBusy={false}
            manager={mgr}
            onSelectModule={vi.fn()}
            onRetrySync={vi.fn().mockResolvedValue(undefined)}
          />
        </ToastProvider>
      );
    }

    await i18n.changeLanguage('zh');
    const { rerender } = render(<ErrorHarness lang="zh" />);
    const zhDot = screen.getByRole('img', { name: '运行异常' });
    expect(zhDot.className).toContain('bg-destructive');
    expect(screen.queryByText('运行中')).not.toBeInTheDocument();

    await i18n.changeLanguage('en');
    rerender(<ErrorHarness lang="en" />);
    const enDot = screen.getByRole('img', { name: 'error' });
    expect(enDot.className).toContain('bg-destructive');
    expect(screen.queryByText('running')).not.toBeInTheDocument();
  });

  it('shows error toast and refreshes when enabling a module transitions enabled=true with last_error', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      moduleSetEnabled: vi.fn().mockResolvedValue({
        id: 'ghcr.io/sheason2019/ride-std-sources',
        version: '0.1.0',
        enabled: true,
        pending: [],
        last_error: 'module `ride-std-sources` init failed: acl denied',
      }),
    } as unknown as HostBridge;
    const { onRefreshModules } = renderExtensions(
      [makeModule({ id: 'ghcr.io/sheason2019/ride-std-sources', enabled: false, disabled: true })],
      bridge,
    );

    fireEvent.contextMenu(screen.getByTestId('central-module-row-ghcr.io/sheason2019/ride-std-sources'));
    await user.click(
      await screen.findByTestId('module-context-toggle-ghcr.io/sheason2019/ride-std-sources'),
    );

    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-sources',
        true,
        [],
      );
      expect(onRefreshModules).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText('module `ride-std-sources` init failed: acl denied')).toBeInTheDocument();
    expect(screen.queryByText('ghcr.io/sheason2019/ride-std-sources is now running')).not.toBeInTheDocument();
    await act(async () => {});
  });

  it('marks outdated state-format modules as incompatible and allows removing them from dialog and context menu', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      moduleRemove: vi.fn().mockResolvedValue({ removed: 'ghcr.io/sheason2019/ride-std-chat' }),
    } as unknown as HostBridge;
    const outdatedModule = makeModule({
      id: 'ghcr.io/sheason2019/ride-std-chat',
      version: '0.1.0',
      enabled: false,
      disabled: true,
      essential: false,
      last_error:
        '/Users/demo/.ride/modules/chat/state.json: incompatible state format 1, expected 4',
    });

    renderExtensions([outdatedModule], bridge, true);

    expect(
      screen.getByTestId('module-incompatible-btn-ghcr.io/sheason2019/ride-std-chat'),
    ).toBeInTheDocument();
    fireEvent.contextMenu(screen.getByTestId('central-module-row-ghcr.io/sheason2019/ride-std-chat'));
    expect(
      await screen.findByTestId('module-context-remove-ghcr.io/sheason2019/ride-std-chat'),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId('module-context-toggle-ghcr.io/sheason2019/ride-std-chat'),
    ).not.toBeInTheDocument();
    await user.keyboard('{Escape}');

    await user.click(
      screen.getByTestId('module-incompatible-btn-ghcr.io/sheason2019/ride-std-chat'),
    );
    expect(await screen.findByTestId('module-incompatible-dialog')).toBeInTheDocument();
    await user.click(screen.getByTestId('central-remove-incompatible-module-btn'));
    expect(await screen.findByTestId('module-remove-confirm-btn')).toBeInTheDocument();
    await user.click(screen.getByTestId('module-remove-confirm-btn'));

    await waitFor(() => {
      expect(bridge.moduleRemove).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-chat',
        false,
      );
    });
  });

  it('surfaces hidden transitive dependency approvals on explicit meta-modules and flat detail lists', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      moduleSetEnabled: vi.fn().mockResolvedValue({
        id: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
        version: '0.1.2',
        enabled: true,
        pending: [],
      }),
    } as unknown as HostBridge;

    const meta = makeModule({
      id: 'ghcr.io/sheason2019/ride-std-ext',
      version: '0.1.2',
      has_wasm: false,
      explicit: true,
      dependencies: [
        {
          package: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
          version: '0.1.0',
        },
      ],
    });
    const hiddenDep = makeModule({
      id: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
      version: '0.1.2',
      enabled: false,
      explicit: false,
      required_permissions: [
        {
          permission: 'kernel/host/fs',
          provider: 'host/kernel',
          description: 'Read and write host filesystem',
          default_permission: 'approve',
          pending: true,
        },
        {
          permission: 'kernel/host/exec',
          provider: 'host/kernel',
          description: 'Run host processes',
          default_permission: 'approve',
          pending: true,
        },
      ],
      pending_permissions: ['kernel/host/fs', 'kernel/host/exec'],
    });
    const modules = [meta, hiddenDep];

    renderExtensions(modules, bridge);

    const row = screen.getByTestId('central-module-row-ghcr.io/sheason2019/ride-std-ext');
    expect(row.querySelector('[aria-label="approval needed"]')).toBeInTheDocument();
    await user.click(screen.getByTestId('module-approve-row-btn-ghcr.io/sheason2019/ride-std-ext'));

    expect(
      await screen.findByText('Approve ghcr.io/sheason2019/ride-std-ext-dispatch'),
    ).toBeInTheDocument();
    await user.click(screen.getByTestId('module-approve-confirm-btn'));

    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-ext-dispatch',
        true,
        ['kernel/host/fs', 'kernel/host/exec'],
      );
    });

    function DetailHarness() {
      const mgr = useModuleManager({ bridge, onRefreshModules: vi.fn().mockResolvedValue(undefined) });
      return (
        <TooltipProvider>
          <ModuleDetailView
            module={meta}
            allModules={modules}
            drillDirection={1}
            incompatibleModules={new Set()}
            canRemove={false}
            actionBusy={false}
            manager={mgr}
            onBack={vi.fn()}
          />
          <ModuleDialogs manager={mgr} />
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
    expect(depItem).toBeInTheDocument();
    expect(
      screen.getByTestId('module-dep-approve-ghcr.io/sheason2019/ride-std-ext-dispatch'),
    ).toBeInTheDocument();
    expect(screen.getByTestId('module-approve-dep-btn')).toBeInTheDocument();
  });

  it('keeps ride-std purely safe with zero dangerous permissions and places dispatch under ride-std-ext', () => {
    const cratesDir = path.resolve(import.meta.dirname, '../../../../../..');
    const stdDir = path.join(cratesDir, 'ride-std');
    const extDir = path.join(cratesDir, 'ride-std-ext');

    const readJson = (p: string) => JSON.parse(fs.readFileSync(p, 'utf8')) as {
      id: string;
      essential?: boolean;
      packages?: Array<{ package?: string; version?: string }>;
      asyncapi?: {
        channels?: Record<string, { address?: string }>;
        operations?: Record<string, { action?: string; channel?: { $ref?: string } }>;
      };
    };
    const channelAddresses = (m: ReturnType<typeof readJson>) =>
      Object.values(m.asyncapi?.channels ?? {}).map((c) => c.address ?? '');
    const hostPrivileged = new Set(['kernel/host/fs', 'kernel/host/exec', 'kernel/host/env']);

    const stdMeta = readJson(path.join(stdDir, 'module.json'));
    const stdManifests = [
      stdMeta,
      ...fs
        .readdirSync(stdDir, { withFileTypes: true })
        .filter((d) => d.isDirectory() && d.name.startsWith('ride-std-'))
        .map((d) => readJson(path.join(stdDir, d.name, 'module.json'))),
    ];

    for (const manifest of stdManifests) {
      expect(
        channelAddresses(manifest).filter((p) => hostPrivileged.has(p)),
        manifest.id,
      ).toEqual([]);
      for (const dep of manifest.packages ?? []) {
        expect(dep.package ?? '', manifest.id).not.toContain('ride-std-ext-');
      }
    }

    const extMeta = readJson(path.join(extDir, 'module.json'));
    expect(extMeta.packages).toContainEqual(
      expect.objectContaining({
        package: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
      }),
    );

    const extDispatch = readJson(path.join(extDir, 'ride-std-ext-dispatch/module.json'));
    expect(extDispatch.essential).toBeFalsy();
    expect(channelAddresses(extDispatch).filter((p) => hostPrivileged.has(p))).toEqual(
      expect.arrayContaining(['kernel/host/fs', 'kernel/host/exec', 'kernel/host/env']),
    );
  });

  it('allows disabling dependency-blocked modules and surfaces warnings instead of disabled toast on blocked enable', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = {
      ...makeBridge(),
      moduleSetEnabled: vi
        .fn()
        .mockResolvedValueOnce({
          id: 'ghcr.io/acme/blocked-mod',
          version: '0.1.2',
          enabled: false,
          pending: [],
        })
        .mockResolvedValueOnce({
          id: 'ghcr.io/acme/disabled-mod',
          version: '0.1.2',
          enabled: false,
          pending: [],
          warnings: ['waiting for dependency `ghcr.io/acme/provider` (disabled)'],
        }),
    } as unknown as HostBridge;

    renderExtensions(
      [
        makeModule({
          id: 'ghcr.io/acme/blocked-mod',
          enabled: false,
          disabled: false,
          last_error: 'waiting for dependency `ghcr.io/acme/provider` (disabled)',
        }),
        makeModule({
          id: 'ghcr.io/acme/disabled-mod',
          enabled: false,
          disabled: true,
        }),
      ],
      bridge,
    );

    // Dependency-blocked module (disabled: false, enabled: false) still offers Disable.
    fireEvent.contextMenu(screen.getByTestId('central-module-row-ghcr.io/acme/blocked-mod'));
    const disableItem = await screen.findByTestId('module-context-toggle-ghcr.io/acme/blocked-mod');
    expect(disableItem).toHaveTextContent('Disable');
    await user.click(disableItem);
    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith('ghcr.io/acme/blocked-mod', false, []);
    });

    // Enabling a disabled module that stays blocked by a dependency shows the backend warning instead of "is now off".
    fireEvent.contextMenu(screen.getByTestId('central-module-row-ghcr.io/acme/disabled-mod'));
    const enableItem = await screen.findByTestId('module-context-toggle-ghcr.io/acme/disabled-mod');
    expect(enableItem).toHaveTextContent('Enable');
    await user.click(enableItem);
    await waitFor(() => {
      expect(bridge.moduleSetEnabled).toHaveBeenCalledWith('ghcr.io/acme/disabled-mod', true, []);
    });
    expect(
      await screen.findByText('waiting for dependency `ghcr.io/acme/provider` (disabled)'),
    ).toBeInTheDocument();
    expect(screen.queryByText('ghcr.io/acme/disabled-mod is now off')).not.toBeInTheDocument();
  });

  it('surfaces non-blocking runtime contract warnings via the incompatible badge and dialog', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const warning =
      'incompatible event schema on `agent/events/bus` with `ghcr.io/sheason2019/ride-std-agent`: missing required property `seq`';
    renderExtensions(
      [
        makeModule({
          id: 'ghcr.io/acme/drifting-mod',
          enabled: true,
          last_error: null,
          warnings: [warning],
        }),
      ],
      makeBridge(),
    );

    const badgeBtn = await screen.findByTestId('module-incompatible-btn-ghcr.io/acme/drifting-mod');
    expect(badgeBtn).toHaveTextContent('Incompatible');
    await user.click(badgeBtn);
    expect(await screen.findByTestId('module-incompatible-dialog')).toBeInTheDocument();
    await user.click(screen.getByTestId('central-details-toggle'));
    expect(await screen.findByTestId('central-sync-detail')).toHaveTextContent(warning);
  });
});
