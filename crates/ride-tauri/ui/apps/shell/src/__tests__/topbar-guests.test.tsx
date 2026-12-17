import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
import { ToastProvider } from '@ride/ui';
import type {
  RideModuleContext,
  RideModuleSdk,
  SyncedUiModule,
  TopBarDeclaration,
} from '@ride/sdk';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import { WorkspaceApp } from '../../../../../../ride-std/ui/src/workspace/WorkspaceApp';
import { ModelsApp } from '../../../../../../ride-std/ui/src/models/ModelsApp';
import { SandboxPoolManager } from '../microfrontends/SandboxPoolManager';
import type {
  AgentView,
  ClientSnapshot,
  ConfigDocument,
} from '../../../../../../ride-std/ui/src/shared/types';

function makeTopBarHarness() {
  const setTopBar = vi.fn<(decl: TopBarDeclaration | null) => void>();
  let handler: ((actionId: string) => void) | null = null;
  const onTopAction = vi.fn((cb: (actionId: string) => void) => {
    handler = cb;
    return () => {
      handler = null;
    };
  });
  return {
    setTopBar,
    onTopAction,
    dispatch: (actionId: string) => handler?.(actionId),
    lastDecl: (): TopBarDeclaration | null | undefined =>
      setTopBar.mock.calls.at(-1)?.[0] as TopBarDeclaration | null | undefined,
  };
}

type TopBarHarness = ReturnType<typeof makeTopBarHarness>;

function guestContext(scope?: string): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
    scope,
  };
}

function makeGuestSdk(opts: {
  topBar: TopBarHarness;
  scope?: string;
  rpcCall?: RideModuleSdk['rpc']['call'];
  http?: RideModuleSdk['ext']['http'];
  navigateModule?: ReturnType<typeof vi.fn>;
}): RideModuleSdk {
  const ctx = guestContext(opts.scope);
  return {
    ext: {
      http:
        opts.http ??
        vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } }),
    },
    rpc: { call: opts.rpcCall ?? vi.fn().mockResolvedValue({}) },
    stream: { subscribe: () => () => {} },
    storage: {
      get: vi.fn().mockResolvedValue(null),
      set: vi.fn().mockResolvedValue(undefined),
      remove: vi.fn().mockResolvedValue(undefined),
      keys: vi.fn().mockResolvedValue([]),
    },
    topics: {
      get: vi.fn().mockResolvedValue(undefined),
      publish: vi.fn().mockResolvedValue(undefined),
      subscribe: () => () => {},
    },
    slots: {
      list: vi.fn().mockResolvedValue([]),
      open: vi.fn().mockResolvedValue(undefined),
      close: vi.fn().mockResolvedValue(undefined),
    },
    context: {
      get: vi.fn().mockResolvedValue(ctx),
      subscribe: (cb: (c: RideModuleContext) => void) => {
        cb(ctx);
        return () => {};
      },
    },
    theme: { getSnapshot: () => ({ mode: 'light', tokens: {} }), onChange: () => () => {} },
    navigation: {
      getSubPath: () => '/',
      pushSubPath: vi.fn(),
      navigateApp: vi.fn().mockResolvedValue(undefined),
      navigateModule: opts.navigateModule ?? vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
    },
    ui: {
      toast: vi.fn(),
      copyText: vi.fn().mockResolvedValue(undefined),
      openUrl: vi.fn().mockResolvedValue(undefined),
      pickFiles: vi.fn().mockResolvedValue([]),
      previewImage: vi.fn().mockResolvedValue(undefined),
    },
    media: {
      uploadPath: vi.fn().mockResolvedValue('asset:images/path.png'),
      size: vi.fn().mockResolvedValue([640, 480]),
      streamInfo: vi.fn().mockResolvedValue(null),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      subscribeInsets: () => () => {},
      getPlatform: () => 'android',
      getLocale: () => 'en',
      topBar: {
        setTopBar: opts.topBar.setTopBar,
        onTopAction: opts.topBar.onTopAction,
      },
    },
  };
}

const mainAgent: AgentView = {
  id: 'agent-1',
  name: 'Main Agent',
  model: 'claude-4',
  effort: 'medium',
  parent_id: null,
  state: 'Idle',
  busy: false,
  failed: null,
  interrupted: false,
  state_label: 'idle',
  status_label: 'Idle',
  usage: {
    input_tokens: 12000,
    output_tokens: 3400,
    cache_read_tokens: 4000,
    cache_write_tokens: 0,
    context_tokens: 11100,
    context_window: 1000000,
  },
  usage_parts: [],
  time_label: 'just now',
  context_label: '11.1k/1M',
};

function chatSnapshot(selected: string | null): ClientSnapshot {
  return {
    agents: [mainAgent],
    models: [
      {
        name: 'claude-4',
        provider: 'anthropic',
        id: 'claude-4',
        default: true,
        context_length: 1000000,
        max_output_tokens: 8192,
        input: ['text'],
        effort: ['low', 'medium', 'high'],
      },
    ],
    commands: [],
    selected,
    live_state: {
      busy: false,
      state_label: null,
      started: false,
      row_count: 0,
      inbox: [],
    },
  };
}

describe('guest topBar declarations (stage 2 P3)', () => {
  it('Chat declares agent title + title action + new FAB, drops the old header card, routes FAB clicks, and clears on unmount', async () => {
    await i18n.changeLanguage('en');
    const harness = makeTopBarHarness();
    const requests: Record<string, unknown>[] = [];
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      requests.push(request);
      if (request.op === 'snapshot') return chatSnapshot('agent-1');
      if (request.op === 'row_count') return 0;
      return null;
    });
    const sdk = makeGuestSdk({ topBar: harness, rpcCall });

    const { unmount } = render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(harness.lastDecl()).toEqual({
        title: 'Main Agent',
      });
    });
    expect(screen.queryByTestId('chat-header')).not.toBeInTheDocument();
    expect(screen.queryByTestId('new-chat-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chat-agent-switch-btn')).not.toBeInTheDocument();
    expect(screen.getByTestId('chat-toolbar')).toBeInTheDocument();
    expect(screen.queryByTestId('chat-find-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chat-find-bar')).not.toBeInTheDocument();
    expect(screen.getByTestId('chat-screen').className).toContain('h-full');
    expect(screen.getByTestId('chat-scroll-viewport').className).toContain('overflow-y-auto');

    const toolbarSafeArea = screen
      .getByTestId('chat-toolbar')
      .closest('[data-slot="safe-area"]') as HTMLElement | null;
    expect(toolbarSafeArea).not.toBeNull();
    expect(toolbarSafeArea?.getAttribute('style') ?? '').toContain('--ride-chrome-top');

    const modelChip = screen.getByTestId('model-chip');
    expect(modelChip).toHaveTextContent('claude-4');
    expect(modelChip).toHaveTextContent('Medium');
    expect(screen.queryByTestId('effort-chip')).not.toBeInTheDocument();
    fireEvent.click(modelChip);
    await waitFor(() => {
      expect(screen.getByTestId('model-option-claude-4')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId('context-indicator-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('context-indicator-popover')).toHaveTextContent('11.1k / 1M tokens');
    });
    fireEvent.click(screen.getByTestId('context-compact-btn'));
    await waitFor(() => {
      expect(requests).toContainEqual(expect.objectContaining({ op: 'compact', agent_id: 'agent-1' }));
    });

    fireEvent.click(screen.getByTestId('chat-agent-drawer-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('agent-drawer-content')).not.toHaveAttribute('aria-hidden', 'true');
    });
    expect(screen.getByTestId('agent-drawer-item-agent-1')).toHaveTextContent('Main Agent');

    fireEvent.click(screen.getByTestId('agent-drawer-new'));
    await waitFor(() => {
      expect(requests).toContainEqual(expect.objectContaining({ op: 'unselect' }));
    });
    expect(screen.getByTestId('agent-drawer-content')).toHaveAttribute('aria-hidden', 'true');

    unmount();
    expect(harness.setTopBar).toHaveBeenLastCalledWith(null);
  });

  it('Chat content never repeats the top-bar New agent wording when no agent is selected', async () => {
    await i18n.changeLanguage('en');
    const harness = makeTopBarHarness();
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') return chatSnapshot(null);
      if (request.op === 'row_count') return 0;
      return null;
    });
    const sdk = makeGuestSdk({ topBar: harness, rpcCall });

    const { unmount } = render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(harness.lastDecl()).toEqual({
        title: 'New agent',
      });
    });
    await waitFor(() => {
      expect(screen.getByTestId('new-chat-empty-state')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('chat-agent-switch-btn')).not.toBeInTheDocument();
    expect(screen.getByTestId('chat-toolbar')).not.toHaveTextContent(/new agent/i);
    expect(screen.getByTestId('new-chat-empty-state')).not.toHaveTextContent(/new agent/i);
    expect(screen.getByPlaceholderText('Message…')).toBeInTheDocument();

    unmount();
  });

  it('Workspace declares its title + new FAB, drops the in-flow header row, and clears on unmount', async () => {
    await i18n.changeLanguage('en');
    const harness = makeTopBarHarness();
    const navigateModule = vi.fn().mockResolvedValue(undefined);
    const requests: Record<string, unknown>[] = [];
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      requests.push(request);
      if (request.op === 'snapshot') return chatSnapshot('agent-1');
      return null;
    });
    const sdk = makeGuestSdk({ topBar: harness, rpcCall, navigateModule });

    const { unmount } = render(
      <ToastProvider>
        <WorkspaceApp sdk={sdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(harness.lastDecl()).toEqual({
        title: 'Workspace',
        primaryAction: { id: 'workspace:new', label: 'New agent', icon: 'plus' },
      });
    });
    expect(screen.queryByTestId('workspace-header')).not.toBeInTheDocument();
    expect(screen.queryByTestId('workspace-new-chat-btn')).not.toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId('workspace-agent-agent-1')).toBeInTheDocument();
    });

    const workspaceSafeArea = screen
      .getByTestId('workspace-screen')
      .closest('[data-slot="safe-area"]') as HTMLElement | null;
    expect(workspaceSafeArea?.getAttribute('style') ?? '').toContain('--ride-chrome-top');

    act(() => harness.dispatch('workspace:new'));
    await waitFor(() => {
      expect(navigateModule).toHaveBeenCalledWith(
        'interface:ghcr.io/sheason2019/ride-api/chat',
        '/chat',
      );
    });
    expect(requests).toContainEqual(expect.objectContaining({ op: 'unselect' }));

    unmount();
    expect(harness.setTopBar).toHaveBeenLastCalledWith(null);
  });

  const modelsDoc: ConfigDocument = {
    providers: {
      openai: {
        apiType: 'openai-responses',
        base_url: 'https://api.openai.com/v1',
        api_key: '',
        models: { 'gpt-5': { id: 'gpt-5' } },
      },
    },
  };

  function makeModelsHttp() {
    return vi.fn().mockImplementation(async ({ method, path: reqPath }: { method: string; path: string }) => {
      if (method === 'GET' && reqPath === '/meta') {
        return {
          status: 200,
          headers: {},
          body: { efforts: ['low', 'medium'], api_types: ['openai-responses'], default_api_type: 'openai-responses' },
        };
      }
      if (method === 'GET' && reqPath === '/config') {
        return { status: 200, headers: {}, body: modelsDoc };
      }
      if (reqPath === '/config/issues') {
        return { status: 200, headers: {}, body: { issues: [] } };
      }
      if (method === 'PUT' && reqPath === '/config') {
        return { status: 200, headers: {}, body: { issues: [], models: [{ name: 'gpt-5' }] } };
      }
      return { status: 404, headers: {}, body: {} };
    });
  }

  it('Models in main scope declares add-provider FAB, switches to save when dirty, saves via FAB, and never duplicates guest primary buttons', async () => {
    await i18n.changeLanguage('en');
    const harness = makeTopBarHarness();
    const http = makeModelsHttp();
    const sdk = makeGuestSdk({ topBar: harness, scope: 'main', http });

    const { unmount } = render(
      <ToastProvider>
        <ModelsApp sdk={sdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(harness.lastDecl()).toEqual({
        title: 'Models',
        primaryAction: { id: 'models:add-provider', label: 'Add provider', icon: 'plus' },
      });
    });
    expect(screen.queryByTestId('add-provider-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('save-config-btn')).not.toBeInTheDocument();
    expect(screen.getByTestId('export-settings-btn')).toBeInTheDocument();
    expect(screen.getByTestId('import-settings-btn')).toBeInTheDocument();

    act(() => harness.dispatch('models:add-provider'));
    await waitFor(() => {
      expect(screen.getByText('Untitled provider')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(harness.lastDecl()).toEqual({
        title: 'Models',
        primaryAction: { id: 'models:save', label: 'Save', icon: 'save' },
      });
    });
    expect(screen.queryByTestId('add-provider-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('save-config-btn')).not.toBeInTheDocument();

    unmount();

    render(
      <ToastProvider>
        <ModelsApp sdk={sdk} />
      </ToastProvider>,
    );
    await waitFor(() => {
      expect(screen.getByDisplayValue('https://api.openai.com/v1')).toBeInTheDocument();
    });
    await waitFor(() => {
      expect(harness.lastDecl()?.primaryAction?.id).toBe('models:add-provider');
    });

    fireEvent.change(screen.getByDisplayValue('https://api.openai.com/v1'), {
      target: { value: 'https://api2.openai.com/v1' },
    });
    await waitFor(() => {
      expect(harness.lastDecl()).toEqual({
        title: 'Models',
        primaryAction: { id: 'models:save', label: 'Save', icon: 'save' },
      });
    });

    act(() => harness.dispatch('models:save'));
    await waitFor(() => {
      expect(http).toHaveBeenCalledWith(expect.objectContaining({ method: 'PUT', path: '/config' }));
    });
    await waitFor(() => {
      expect(harness.lastDecl()?.primaryAction?.id).toBe('models:add-provider');
    });
  });

  it('Models embedded in settings scope keeps guest add/save/export/import controls and declares nothing', async () => {
    await i18n.changeLanguage('en');
    const harness = makeTopBarHarness();
    const http = makeModelsHttp();
    const sdk = makeGuestSdk({ topBar: harness, scope: 'settings', http });

    render(
      <ToastProvider>
        <ModelsApp sdk={sdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
    });
    expect(screen.getByTestId('add-provider-btn')).toBeInTheDocument();
    expect(screen.getByTestId('save-config-btn')).toBeInTheDocument();
    expect(screen.getByTestId('export-settings-btn')).toBeInTheDocument();
    expect(screen.getByTestId('import-settings-btn')).toBeInTheDocument();

    fireEvent.change(screen.getByDisplayValue('https://api.openai.com/v1'), {
      target: { value: 'https://api2.openai.com/v1' },
    });
    await new Promise((resolve) => setTimeout(resolve, 30));
    expect(harness.setTopBar).not.toHaveBeenCalled();
  });

  it('SandboxPoolManager stamps the slot scope onto the guest context', () => {
    const manager = new SandboxPoolManager(2, {
      themeSnapshot: { mode: 'light', tokens: {} },
      locale: 'en',
      baseContext: guestContext(),
      platform: 'android',
    });
    const ctx = manager.buildSlotContext({
      mod: {
        id: 'ride-std/ride-std-workspace',
        storage_key: 'ride-std-workspace',
      } as unknown as SyncedUiModule,
      subPath: '/models',
      routeParams: {},
      scope: 'settings',
    });
    expect(ctx.scope).toBe('settings');
    expect(ctx.routePath).toBe('/models');
    expect(ctx.moduleIdentity).toEqual({
      id: 'ride-std/ride-std-workspace',
      storageKey: 'ride-std-workspace',
    });
    manager.dispose();
  });
});
