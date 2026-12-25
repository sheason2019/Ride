import { describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import App from '../App';
import type { HostBridge } from '../state/hostBridge';
import type { HostEventFrame, ModuleView, PendingApprovalRequest } from '../state/hostTypes';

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
    permissionDefinitions: vi.fn().mockResolvedValue([]),
    permissionResolve: vi.fn().mockResolvedValue(true),
    permissionSetGrant: vi.fn().mockResolvedValue({
      id: 'ghcr.io/sheason2019/ride-std-agent',
      version: '0.1.2',
      enabled: true,
      pending: [],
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
  it('displays live runtime approval prompt with call chain and resolves user decision', async () => {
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
      permission: 'ghcr.io/sheason2019/ride-std-ext-dispatch:tools/exec',
      description: 'Execute host bash commands and file edits via dispatch tools',
      reason: 'Run shell commands requested by the user',
      detail: 'bash: ls -la /tmp',
      call_chain: [
        'ghcr.io/sheason2019/ride-std-chat',
        'ghcr.io/sheason2019/ride-std-agent',
      ],
      channel: 'ghcr.io/sheason2019/ride-std-ext-dispatch#tools/exec',
      created_at_ms: 1_700_000_000_000,
      expires_at_ms: 1_700_000_120_000,
    };

    act(() => {
      emitFrame?.({ type: 'pending_permissions', data: [req] });
    });

    await waitFor(() => {
      expect(screen.getByTestId('runtime-permission-dialog')).toBeInTheDocument();
    });
    expect(screen.getByTestId('runtime-perm-call-chain')).toHaveTextContent(
      'ghcr.io/sheason2019/ride-std-chat → ghcr.io/sheason2019/ride-std-agent',
    );
    expect(screen.getByTestId('runtime-perm-detail')).toHaveTextContent('bash: ls -la /tmp');

    await user.click(screen.getByTestId('runtime-perm-allow-once'));
    await waitFor(() => {
      expect(bridge.permissionResolve).toHaveBeenCalledWith('req-42', 'allow_once');
      expect(screen.queryByTestId('runtime-permission-dialog')).not.toBeInTheDocument();
    });
  });

  it('renders defined permissions and lets users update requested permission grants in ModuleDetailView', async () => {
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
            id: 'ghcr.io/sheason2019/ride-std-ext-dispatch:tools/exec',
            name: 'tools/exec',
            provider: 'ghcr.io/sheason2019/ride-std-ext-dispatch',
            description: 'Execute host bash commands and file edits',
            approval: 'prompt',
            channels: ['#tools/exec'],
          },
        ],
        required_permissions: [
          {
            permission: 'host/kernel:exec',
            provider: 'host/kernel',
            description: 'Run host processes',
            reason: 'Spawn bash processes for tool calls',
            approval: 'install',
            decision: 'allow',
          },
          {
            permission: 'ghcr.io/sheason2019/ride-std-ext-mcp:tools/call',
            provider: 'ghcr.io/sheason2019/ride-std-ext-mcp',
            description: 'Invoke external MCP tools',
            reason: 'Delegate tool calls to MCP servers',
            approval: 'prompt',
            optional: true,
          },
        ],
        pending_permissions: [],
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
    window.location.hash = '#/central/modules/ghcr.io%2Fsheason2019%2Fride-std-ext-dispatch';

    render(<App bridge={bridge} />);
    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
    });

    expect(screen.getByTestId('module-defined-permissions-list')).toHaveTextContent(
      'ghcr.io/sheason2019/ride-std-ext-dispatch:tools/exec',
    );
    expect(screen.getByTestId('module-defined-permissions-list')).toHaveTextContent('#tools/exec');

    // Install-policy permission exposes only Allow and Deny (no Ask).
    expect(screen.getByTestId('module-perm-host/kernel:exec-allow')).toBeInTheDocument();
    expect(screen.getByTestId('module-perm-host/kernel:exec-deny')).toBeInTheDocument();
    expect(screen.queryByTestId('module-perm-host/kernel:exec-ask')).not.toBeInTheDocument();

    // Prompt-policy permission exposes Allow, Ask, and Deny.
    expect(
      screen.getByTestId('module-perm-ghcr.io/sheason2019/ride-std-ext-mcp:tools/call-allow'),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('module-perm-ghcr.io/sheason2019/ride-std-ext-mcp:tools/call-ask'),
    ).toBeInTheDocument();
    expect(
      screen.getByTestId('module-perm-ghcr.io/sheason2019/ride-std-ext-mcp:tools/call-deny'),
    ).toBeInTheDocument();

    await user.click(screen.getByTestId('module-perm-host/kernel:exec-deny'));
    await waitFor(() => {
      expect(bridge.permissionSetGrant).toHaveBeenCalledWith(
        'ghcr.io/sheason2019/ride-std-ext-dispatch',
        'host/kernel:exec',
        'deny',
      );
    });
  });
});
