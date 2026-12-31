import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import App from '../App';
import type { HostBridge } from '../state/hostBridge';
import type { HostEventFrame, ModuleView, PendingApprovalRequest } from '../state/hostTypes';
import { ModuleFrame } from '../components/ModuleFrame';
import { PermissionApprovalDialog } from '../components/PermissionApprovalDialog';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';

function makeRuntimeBridge(
  onSubscribe: (cb: (frame: HostEventFrame) => void) => void,
  modules: ModuleView[] = [],
): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    centralsLoad: vi.fn().mockResolvedValue({ centrals: [], current: '', token: '' }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: modules.length, ui_module_count: 0 },
    }),
    centralSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 0,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 0, ui_module_count: 0 },
    }),
    centralForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({ id: '', version: '0.1.0', enabled: true }),
    moduleInstallBytes: vi.fn().mockResolvedValue({ id: '', version: '0.1.0', enabled: true }),
    moduleSetEnabled: vi.fn().mockResolvedValue({ id: '', version: '0.1.0', enabled: true }),
    permissionsPending: vi.fn().mockResolvedValue([]),
    permissionResolve: vi.fn().mockResolvedValue(true),
    permissionSetGrant: vi.fn().mockResolvedValue({
      id: 'ghcr.io/sheason2019/ride-std-agent',
      version: '0.1.2',
      enabled: true,
    }),
    permissionEnsure: vi.fn().mockResolvedValue({
      granted: false,
      status: 'needs_settings',
      permission: 'kernel/host/fs',
      decision: null,
      default_permission: 'approve',
      settings_route:
        '/central/modules/ghcr.io%2Fsheason2019%2Fride-std-ext-dispatch?permission=kernel%2Fhost%2Ffs',
    }),
    modulesList: vi.fn().mockResolvedValue(modules),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncModules: vi.fn().mockResolvedValue({ phase: 'ready', module_count: modules.length }),
    subscribeHostEvents: vi.fn().mockImplementation(async (cb) => {
      onSubscribe(cb);
    }),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
  };
}

describe('Unified permission model UI (runtime approval & grant controls)', () => {
  it('displays live runtime approval prompt focused on capability and detail without call-chain noise', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const bridge = makeRuntimeBridge((cb) => {
      emitFrame = cb;
    });

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    const req: PendingApprovalRequest = {
      request_id: 'req-42',
      caller: 'ghcr.io/sheason2019/ride-std-agent',
      provider: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
      permission: 'dispatch/tools/exec',
      description: 'Execute host bash commands and file edits via dispatch tools',
      reason: 'Run shell commands requested by the user',
      detail: 'bash: ls -la /tmp',
      call_chain: [
        'ghcr.io/sheason2019/ride-std-chat',
        'ghcr.io/sheason2019/ride-std-agent',
      ],
      channel: 'dispatch/tools/exec',
      created_at_ms: 1_700_000_000_000,
      expires_at_ms: 1_700_000_120_000,
    };

    act(() => {
      emitFrame?.({ type: 'pending_permissions', data: [req] });
    });

    await waitFor(() => {
      expect(screen.getByTestId('runtime-permission-dialog')).toBeInTheDocument();
    });
    expect(screen.getByRole('heading', { name: req.description })).toBeInTheDocument();
    expect(screen.getByTestId('runtime-perm-detail')).toHaveTextContent('bash: ls -la /tmp');
    expect(screen.queryByTestId('runtime-perm-call-chain')).not.toBeInTheDocument();
    expect(screen.queryByText(/ride-std-chat/)).not.toBeInTheDocument();

    await user.click(screen.getByTestId('runtime-perm-allow-once'));
    await waitFor(() => {
      expect(bridge.permissionResolve).toHaveBeenCalledWith('req-42', 'allow_once');
      expect(screen.queryByTestId('runtime-permission-dialog')).not.toBeInTheDocument();
    });
  });

  it('renders binary switches for WASI permissions, 3-state controls for runtime permissions, and highlights ?permission=', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const modules: ModuleView[] = [
      {
        id: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
        storage_key: 'ride-std-ext-dispatch',
        version: '0.1.2',
        enabled: true,
        explicit: true,
        defined_permissions: [
          {
            id: 'dispatch/tools/exec',
            provider: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
            description: 'Execute host bash commands and file edits',
            default_permission: 'approve',
            mode: 'request',
          },
        ],
        required_permissions: [
          {
            permission: 'kernel/host/fs',
            provider: 'host/kernel',
            description: 'Read and write host filesystem',
            reason: 'Access workspace files under /host',
            default_permission: 'approve',
          },
          {
            permission: 'kernel/host/exec',
            provider: 'host/kernel',
            description: 'Run host processes',
            reason: 'Spawn bash processes for tool calls',
            default_permission: 'approve',
            decision: 'allow',
          },
          {
            permission: 'mcp/tools/call',
            provider: 'ghcr.io/sheason2019/ride-std-ext-mcp',
            description: 'Invoke external MCP tools',
            reason: 'Delegate tool calls to MCP servers',
            default_permission: 'approve',
            optional: true,
          },
        ],
        has_wasm: true,
        has_assets: false,
        essential: false,
        order: 1,
        source: { kind: 'binary' },
        installed_at: '2026-12-25T00:00:00Z',
        last_error: null,
      },
    ];

    const bridge = makeRuntimeBridge(() => {}, modules);
    window.location.hash =
      '#/central/modules/ghcr.io%2Fsheason2019%2Fride-std-ext-dispatch?permission=kernel%2Fhost%2Ffs';

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });

    expect(screen.getByTestId('module-defined-permissions-list')).toHaveTextContent(
      'dispatch/tools/exec',
    );
    expect(
      screen.queryByTestId('module-default-permissions-disclosure'),
    ).not.toBeInTheDocument();

    // Host FS permission shares the exact same uniform 3-option Dialog (allow / ask / deny).
    const fsRow = screen.getByTestId('module-permission-row-kernel/host/fs');
    expect(fsRow).not.toHaveTextContent('allow-list');
    expect(fsRow).not.toHaveTextContent('approve');

    const fsTrigger = screen.getByTestId('module-perm-kernel/host/fs-trigger');
    expect(fsTrigger).toHaveAttribute('data-decision', 'ask');
    expect(fsTrigger).toHaveTextContent('Ask');
    await user.click(fsTrigger);
    await waitFor(() => {
      expect(screen.getByTestId('module-perm-dialog-kernel/host/fs')).toBeInTheDocument();
      expect(screen.getByTestId('module-perm-kernel/host/fs-allow')).toBeInTheDocument();
    });
    expect(screen.getByTestId('module-perm-kernel/host/fs-ask')).toHaveAttribute(
      'aria-checked',
      'true',
    );
    expect(screen.getByTestId('module-perm-kernel/host/fs-deny')).toHaveAttribute(
      'aria-checked',
      'false',
    );
    await user.keyboard('{Escape}');

    const execTrigger = screen.getByTestId('module-perm-kernel/host/exec-trigger');
    expect(execTrigger).toHaveAttribute('data-decision', 'allow');
    expect(execTrigger).toHaveTextContent('Always allow');

    const mcpTrigger = screen.getByTestId('module-perm-mcp/tools/call-trigger');
    expect(mcpTrigger).toHaveAttribute('data-decision', 'ask');
    expect(mcpTrigger).toHaveTextContent('Ask');

    // Selecting a new option in the ListTile picker persists the grant via bridge.
    await user.click(execTrigger);
    await waitFor(() => {
      expect(screen.getByTestId('module-perm-kernel/host/exec-deny')).toBeInTheDocument();
    });
    expect(screen.getByTestId('module-perm-kernel/host/exec-allow')).toHaveAttribute(
      'aria-checked',
      'true',
    );
    expect(screen.getByTestId('module-perm-kernel/host/exec-ask')).toHaveAttribute(
      'aria-checked',
      'false',
    );
    await user.click(screen.getByTestId('module-perm-kernel/host/exec-deny'));
    await waitFor(() => {
      expect(bridge.permissionSetGrant).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-ext-dispatch',
        'kernel/host/exec',
        'deny',
      );
    });
  });

  it('opens Module Detail from the runtime approval modal Settings button', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let emitFrame: ((frame: HostEventFrame) => void) | null = null;
    const modules: ModuleView[] = [
      {
        id: 'ghcr.io/sheason2019/ride-std-agent',
        storage_key: 'ride-std-agent',
        version: '0.1.2',
        enabled: true,
        explicit: true,
        required_permissions: [
          {
            permission: 'dispatch/tools/exec',
            provider: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
            description: 'Execute host bash commands',
            default_permission: 'approve',
          },
        ],
        has_wasm: true,
        has_assets: false,
        essential: false,
        order: 1,
        source: { kind: 'binary' },
        installed_at: '2026-12-25T00:00:00Z',
        last_error: null,
      },
    ];
    const bridge = makeRuntimeBridge((cb) => {
      emitFrame = cb;
    }, modules);
    window.location.hash = '#/central';

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('central-list-view')).toBeInTheDocument();
    });

    act(() => {
      emitFrame?.({
        type: 'pending_permissions',
        data: [
          {
            request_id: 'req-settings',
            caller: 'ghcr.io/sheason2019/ride-std-agent',
            provider: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
            permission: 'dispatch/tools/exec',
            description: 'Execute host bash commands',
            created_at_ms: 1,
            expires_at_ms: 120_000,
          },
        ],
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('runtime-perm-open-settings')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('runtime-perm-open-settings'));

    await waitFor(() => {
      expect(bridge.permissionResolve).toHaveBeenCalledWith('req-settings', 'deny_once');
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });
    expect(window.location.hash).toContain('permission=dispatch%2Ftools%2Fexec');
    expect(screen.getByTestId('module-permission-row-dispatch/tools/exec')).toBeInTheDocument();
  });

  it('bridges sdk.permissions.check, ensure, and openSettings across ModuleFrame postMessage RPC', async () => {
    const ensurePermission = vi.fn().mockResolvedValue({
      granted: false,
      status: 'needs_settings',
      permission: 'kernel/host/fs',
      decision: null,
      default_permission: 'approve',
      settings_route: '/central/modules/local%2Fdemo?permission=kernel%2Fhost%2Ffs',
    });
    const openPermissionSettings = vi.fn().mockResolvedValue(undefined);
    render(
      <ModuleFrame
        mod={{
          id: 'local/demo',
          storage_key: 'demo',
          version: '0.1.0',
          origin_url: 'http://demo.localhost:17433',
          host_role: 'peer',
        }}
        host={{ ensurePermission, openPermissionSettings }}
        themeSnapshot={{ mode: 'light' }}
        locale="en"
      />,
    );

    const iframe = screen.getByTestId('module-frame-iframe-demo') as HTMLIFrameElement;
    const { sdk } = attachModuleFrameGuest(iframe);
    expect(sdk.permissions).toBeDefined();

    const checked = await sdk.permissions!.check('kernel/host/fs');
    expect(checked.status).toBe('needs_settings');
    expect(ensurePermission).toHaveBeenCalledWith('local/demo', 'kernel/host/fs', {
      mode: 'check',
    });

    const ensured = await sdk.permissions!.ensure('kernel/host/fs', {
      detail: 'read /tmp/a',
      guide: true,
    });
    expect(ensured.granted).toBe(false);
    expect(ensurePermission).toHaveBeenCalledWith('local/demo', 'kernel/host/fs', {
      mode: 'ensure',
      detail: 'read /tmp/a',
      guide: true,
    });

    await sdk.permissions!.openSettings('kernel/host/fs');
    expect(openPermissionSettings).toHaveBeenCalledWith('local/demo', 'kernel/host/fs');
    sdk.dispose?.();
  });

  it('links used and provided permissions as bidirectional mirrors with synchronized controls', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const peerId = 'ghcr.io/sheason2019/ride-std-peer';
    const chatId = 'ghcr.io/sheason2019/ride-std-chat';
    const modules: ModuleView[] = [
      {
        id: peerId,
        storage_key: 'ride-std-peer',
        version: '0.1.2',
        enabled: true,
        explicit: true,
        defined_permissions: [
          {
            id: 'peer/media/read',
            provider: peerId,
            description: 'Read cached media attachment bytes',
            default_permission: 'approve',
            allow_list: [chatId],
            mode: 'request',
          },
          {
            id: 'peer/ext/commands',
            provider: peerId,
            description: 'Register slash commands on peer',
            default_permission: 'allow',
            mode: 'gather',
          },
        ],
        required_permissions: [],
        has_wasm: true,
        has_assets: false,
        essential: false,
        order: 1,
        source: { kind: 'binary' },
        installed_at: '2026-12-25T00:00:00Z',
        last_error: null,
      },
      {
        id: chatId,
        storage_key: 'ride-std-chat',
        version: '0.1.2',
        enabled: true,
        explicit: true,
        defined_permissions: [],
        required_permissions: [
          {
            permission: 'peer/media/read',
            provider: peerId,
            description: 'Read cached media attachment bytes',
            default_permission: 'approve',
            in_allow_list: true,
          },
        ],
        has_wasm: true,
        has_assets: true,
        essential: false,
        order: 2,
        source: { kind: 'binary' },
        installed_at: '2026-12-25T00:00:00Z',
        last_error: null,
      },
    ];

    const bridge = makeRuntimeBridge(() => {}, modules);
    window.location.hash = `#/central/modules/${encodeURIComponent(peerId)}`;

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-header')).toHaveTextContent(peerId);
    });

    // Provided permission rows default to collapsed accordion showing only module count
    const defaultTrigger = screen.getByTestId('module-defined-permission-trigger-peer/media/read');
    expect(defaultTrigger).toHaveAttribute('aria-expanded', 'false');
    expect(defaultTrigger).toHaveTextContent('1 modules');
    expect(
      screen.queryByTestId(`module-defined-caller-link-peer/media/read-${chatId}`),
    ).not.toBeInTheDocument();

    // Expanding the accordion reveals a read-only full-row navigation ListTile (no inline grant editing)
    await user.click(defaultTrigger);
    expect(defaultTrigger).toHaveAttribute('aria-expanded', 'true');
    const callerRow = await screen.findByTestId(
      `module-defined-caller-link-peer/media/read-${chatId}`,
    );
    expect(callerRow).toHaveAttribute('data-decision', 'allow');
    expect(callerRow).toHaveTextContent('Always allow');
    expect(
      screen.queryByTestId(`module-defined-perm-${chatId}-peer/media/read-trigger`),
    ).not.toBeInTheDocument();

    // Provided permissions with zero callers stay inline in the same list showing 0 modules
    const unusedRow = screen.getByTestId('module-defined-permission-row-peer/ext/commands');
    expect(unusedRow).toHaveTextContent('0 modules');
    expect(
      screen.queryByTestId('module-defined-permissions-disclosure'),
    ).not.toBeInTheDocument();

    // Clicking anywhere on the caller ListTile pushes onto the route stack (peer -> chat)
    await user.click(callerRow);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-header')).toHaveTextContent(chatId);
    });
    expect(window.location.hash).toContain('permission=peer%2Fmedia%2Fread');
    expect(screen.getByTestId('module-permission-row-peer/media/read')).toBeInTheDocument();

    // Editing happens on the consumer's own page
    await user.click(screen.getByTestId('module-perm-peer/media/read-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('module-perm-peer/media/read-deny')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('module-perm-peer/media/read-deny'));
    await waitFor(() => {
      expect(bridge.permissionSetGrant).toHaveBeenCalledWith(chatId, 'peer/media/read', 'deny');
    });

    // Caller side shows clickable mirror link back to the provider module (peer -> chat -> peer)
    const providerLink = screen.getByTestId('module-perm-provider-link-peer/media/read');
    expect(providerLink).toHaveTextContent('from ride-std-peer');
    expect(within(providerLink).getByText('ride-std-peer').className).toContain('font-mono');
    await user.click(providerLink);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-header')).toHaveTextContent(peerId);
    });
    const definedRow = screen.getByTestId('module-defined-permission-row-peer/media/read');
    expect(definedRow).toHaveTextContent('Ask by default');
    expect(definedRow).not.toHaveTextContent('gather');
    expect(definedRow).not.toHaveTextContent('request');
    expect(
      screen.getByTestId('module-defined-permission-trigger-peer/media/read'),
    ).toHaveAttribute('aria-expanded', 'true');

    // Back pops the pushed module route step-by-step (peer -> chat -> peer -> /central/detail)
    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-header')).toHaveTextContent(chatId);
    });
    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-header')).toHaveTextContent(peerId);
    });
    await user.click(screen.getByTestId('module-detail-back-btn'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
  });

  it('formats CJK-Latin spacing and deduplicates description in PermissionApprovalDialog reason under zh locale', async () => {
    await i18n.changeLanguage('zh');
    const req: PendingApprovalRequest = {
      request_id: 'req-cjk',
      caller: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
      provider: 'host/kernel',
      permission: 'kernel/host/fs',
      description: '读写宿主机文件',
      reason: '需要访问MCP服务配置',
      detail: 'open /etc/hosts',
      call_chain: ['ghcr.io/sheason2019/ride-std-ext-dispatch'],
      channel: 'kernel/host/fs',
      created_at_ms: 1,
      expires_at_ms: 2,
    };
    const { rerender } = render(
      <PermissionApprovalDialog
        pending={[req]}
        onResolve={vi.fn().mockResolvedValue(true)}
      />,
    );
    expect(screen.getByText('需要访问 MCP 服务配置')).toBeInTheDocument();

    rerender(
      <PermissionApprovalDialog
        pending={[{ ...req, request_id: 'req-dup', reason: '读写宿主机文件' }]}
        onResolve={vi.fn().mockResolvedValue(true)}
      />,
    );
    expect(screen.queryByText('读写宿主机文件')).not.toBeInTheDocument();
  });
});
