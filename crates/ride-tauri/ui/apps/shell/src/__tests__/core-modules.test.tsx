import { describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { ToastProvider } from '@ride/ui';
import type {
  BundleView,
  RideModuleContext,
  RideModuleSdk,
  SyncedUiModule,
} from '@ride/sdk';
import type {
  AgentView,
  ConfigDocument,
  LiveState,
  ModelView,
  PromptView,
  SlashCommand,
} from '../state/legacyTypes';
import type { HostBridge } from '../state/hostBridge';
import { ChatRow } from '../modules/chat/ChatRow';
import { ChatScreen } from '../modules/chat/ChatScreen';
import { WorkspaceScreen } from '../modules/workspace/WorkspaceScreen';
import { SettingsScreen } from '../modules/settings/SettingsScreen';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    prefsLoad: vi.fn().mockResolvedValue({
      sidebar: 'shown',
      sidebar_mode: '',
      theme: 'light',
      locale: 'en',
      daemons: [],
      current: '',
      token: '',
    }),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      engine_ready: true,
      url: 'http://127.0.0.1:17433',
      selected: null,
      bundle_sync: { phase: 'ready', has_engine: true, module_count: 1 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      engine_ready: true,
      url: 'http://127.0.0.1:17433',
      selected: null,
      bundle_sync: { phase: 'ready', has_engine: true, module_count: 1 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundlesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue(true),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleZip: vi.fn().mockResolvedValue(null),
    sendChat: vi.fn().mockResolvedValue(undefined),
    interrupt: vi.fn().mockResolvedValue(undefined),
    withdraw: vi.fn().mockResolvedValue({ text: 'last user line' }),
    runSlash: vi.fn().mockResolvedValue(undefined),
    uploadMediaBytes: vi.fn().mockResolvedValue('asset:images/pasted.png'),
    deleteAgent: vi.fn().mockResolvedValue(['agent-2']),
    extHttp: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } }),
    meta: vi.fn().mockResolvedValue({
      efforts: ['low', 'medium', 'high'],
      api_types: ['openai-responses', 'anthropic'],
      default_api_type: 'openai-responses',
    }),
    getConfig: vi.fn().mockResolvedValue({ providers: {}, models: {}, defaults: {} }),
    saveConfig: vi.fn().mockResolvedValue([]),
    ...overrides,
  };
}

const dummyContext: RideModuleContext = {
  daemonUrl: 'http://127.0.0.1:17433',
  daemonConnected: true,
  moduleIdentity: { bundle: 'ride-std', module: 'chat' },
  routePath: '/',
  routeParams: {},
  theme: 'light',
  locale: 'en',
  nativeVibrancy: false,
};

const dummySdk = (): RideModuleSdk => ({
  ext: { http: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: {} }) },
  rpc: { call: vi.fn().mockResolvedValue({}) },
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
  context: {
    get: vi.fn().mockResolvedValue(dummyContext),
    subscribe: () => () => {},
  },
  theme: { getSnapshot: () => ({ mode: 'light', tokens: {} }), onChange: () => () => {} },
  navigation: {
    getSubPath: () => '/',
    pushSubPath: vi.fn(),
    navigateApp: vi.fn().mockResolvedValue(undefined),
    navigateModule: vi.fn().mockResolvedValue(undefined),
    goBack: vi.fn().mockResolvedValue(undefined),
  },
  ui: {
    toast: vi.fn(),
    copyText: vi.fn().mockResolvedValue(undefined),
    openUrl: vi.fn().mockResolvedValue(undefined),
    pickFiles: vi.fn().mockResolvedValue([]),
  },
  layout: {
    getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
    getPlatform: () => 'macos',
    getLocale: () => 'en',
  },
});

const sampleAgents: AgentView[] = [
  {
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
    usage_parts: ['1.2k tok'],
    time_label: 'just now',
    context_label: null,
  },
  {
    id: 'agent-2',
    name: 'Research Subagent',
    model: 'claude-4',
    effort: null,
    parent_id: 'agent-1',
    state: 'Answering',
    busy: true,
    failed: null,
    interrupted: false,
    state_label: 'working',
    status_label: 'Answering',
    usage_parts: [],
    time_label: '1s ago',
    context_label: null,
  },
];

const sampleModels: ModelView[] = [
  {
    id: 'claude-4',
    name: 'claude-4',
    provider: 'anthropic',
    default: true,
    input: ['text', 'image'],
    effort: ['low', 'medium', 'high'],
  },
];

const sampleCommands: SlashCommand[] = [
  {
    name: 'compact',
    usage: '/compact',
    description: 'Compact conversation history',
    scope: 'agent',
    action: 'compact',
  },
  {
    name: 'clear',
    usage: '/clear',
    description: 'Clear draft',
    scope: 'agent',
    action: 'clear',
  },
];

describe('Chat, Workspace & Settings core modules', () => {
  it('lazily fetches viewport + trailing rows via @tanstack/react-virtual, merges Thinking+Tool, and handles Composer paste/slash/withdraw/interrupt', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    if (!URL.createObjectURL) {
      URL.createObjectURL = vi.fn(() => 'blob:mock-preview');
    }

    const rowAt29: PromptView = {
      id: 'row-29',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        { Thinking: { text: 'Checking repo state...', started_at: null, ended_at: null, ended: true } },
        {
          Tool: {
            call_id: 'call-1',
            name: 'bash',
            verb: 'run',
            summary: 'git status',
            location: null,
            display_style: 'Code',
            tail_preview: false,
            arguments: '{"cmd":"git status"}',
            media: [],
            output: 'clean tree',
            stderr: null,
            exit_code: 0,
            status: 'Succeeded',
            started_at: null,
            elapsed_ms: 420,
          },
        },
        { Content: { text: 'Repository is clean and ready.', image_sizes: [] } },
      ],
      images: [],
      sender: null,
    };

    const promptAt = vi.fn().mockImplementation(async (_agentId: string, index: number) => {
      if (index === 29) return rowAt29;
      return {
        id: `row-${index}`,
        role: index % 2 === 0 ? 'User' : 'Assistant',
        status: 'Complete',
        parts: [{ Content: { text: `Message #${index}`, image_sizes: [] } }],
        images: [],
        sender: null,
      } satisfies PromptView;
    });

    const liveState: LiveState = {
      busy: false,
      state_label: null,
      started: true,
      row_count: 30,
      inbox: [{ text: 'queued follow-up', media: [] }],
    };

    const bridge = makeBridge({
      rowCount: vi.fn().mockResolvedValue(30),
      promptAt,
    });

    const { rerender } = render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatScreen
            bridge={bridge}
            agents={sampleAgents}
            models={sampleModels}
            commands={sampleCommands}
            selectedAgentId="agent-1"
            liveState={liveState}
            conversationTick={{ seq: 1, step: { kind: 'whole' } }}
            uiModules={[]}
            themeSnapshot={{ mode: 'light', tokens: {} }}
            isCompact={false}
            onSelectAgent={vi.fn().mockResolvedValue(undefined)}
            onOpenSettings={vi.fn()}
            createSdkForModule={dummySdk}
            moduleContext={dummyContext}
          />
        </div>
      </ToastProvider>,
    );

    // Wait for trailing active row (29) to be fetched lazily; middle rows are NOT fetched eagerly
    await waitFor(() => {
      expect(promptAt).toHaveBeenCalledWith('agent-1', 29);
    });
    expect(promptAt.mock.calls.length).toBeLessThan(15);
    expect(screen.getByTestId('chat-header')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('chat-find-btn')).not.toHaveAttribute('data-tauri-drag-region');

    // Slash completion in Composer
    const textarea = screen.getByTestId('composer-input') as HTMLTextAreaElement;
    await user.type(textarea, '/com');
    await waitFor(() => {
      expect(screen.getByText('/compact')).toBeInTheDocument();
    });
    await user.keyboard('{Tab}');
    expect(textarea.value).toBe('/compact ');

    // Clear and press ArrowUp when empty -> withdraw queued inbox message into composer
    await user.clear(textarea);
    await user.keyboard('{ArrowUp}');
    await waitFor(() => {
      expect(bridge.withdraw).toHaveBeenCalled();
      expect(textarea.value).toBe('queued follow-up');
    });
    await user.clear(textarea);

    // Clipboard image paste -> uploadMediaBytes + preview chip
    const png = new File([new Uint8Array([137, 80, 78, 71])], 'paste.png', { type: 'image/png' });
    if (typeof png.arrayBuffer !== 'function') {
      Object.defineProperty(png, 'arrayBuffer', {
        value: async () => new Uint8Array([137, 80, 78, 71]).buffer,
      });
    }
    const pasteEvent = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(pasteEvent, 'clipboardData', {
      enumerable: true,
      value: {
        items: [{ kind: 'file', type: 'image/png', getAsFile: () => png }],
        files: [png],
      },
    });
    fireEvent(textarea, pasteEvent);
    await waitFor(() => {
      expect(bridge.uploadMediaBytes).toHaveBeenCalledWith('agent-1', expect.any(Uint8Array));
      expect(screen.getByAltText('paste.png')).toHaveAttribute(
        'src',
        'ride-media://agent-1/images/pasted.png',
      );
    });

    // Send message with attached image
    await user.type(textarea, 'Look at this screenshot');
    await user.click(screen.getByTestId('send-btn'));
    await waitFor(() => {
      expect(bridge.sendChat).toHaveBeenCalledWith(
        'agent-1',
        'Look at this screenshot',
        ['asset:images/pasted.png'],
      );
    });

    // Busy state exposes interrupt button
    rerender(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatScreen
            bridge={bridge}
            agents={sampleAgents}
            models={sampleModels}
            commands={sampleCommands}
            selectedAgentId="agent-1"
            liveState={{ ...liveState, busy: true }}
            conversationTick={{ seq: 2, step: { kind: 'live' } }}
            uiModules={[]}
            themeSnapshot={{ mode: 'light', tokens: {} }}
            isCompact={false}
            onSelectAgent={vi.fn().mockResolvedValue(undefined)}
            onOpenSettings={vi.fn()}
            createSdkForModule={dummySdk}
            moduleContext={dummyContext}
          />
        </div>
      </ToastProvider>,
    );
    await user.click(screen.getByTestId('interrupt-btn'));
    expect(bridge.interrupt).toHaveBeenCalled();
  });

  it('renders Workspace agent hierarchy, subagent tree, and machines ext_http list', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge({
      extHttp: vi.fn().mockResolvedValue({
        status: 200,
        headers: {},
        body: {
          machines: [
            { id: 'mac-mini', name: 'Build Node', os: 'macos', online: true, host: '10.0.0.5' },
          ],
        },
      }),
    });

    render(
      <ToastProvider>
        <WorkspaceScreen
          bridge={bridge}
          agents={sampleAgents}
          selectedAgentId="agent-1"
          uiModules={[]}
          onSelectAgentAndOpenChat={vi.fn().mockResolvedValue(undefined)}
          onOpenModuleRoute={vi.fn()}
        />
      </ToastProvider>,
    );

    expect(screen.getByTestId('workspace-header')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('workspace-new-chat-btn')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.getByTestId('workspace-agent-agent-1')).toBeInTheDocument();
    // Subagent tree starts expanded, can be collapsed and re-expanded
    expect(screen.getByTestId('workspace-agent-agent-2')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Collapse' }));
    expect(screen.queryByTestId('workspace-agent-agent-2')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Expand' }));
    expect(screen.getByTestId('workspace-agent-agent-2')).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByTestId('machine-item-mac-mini')).toBeInTheDocument();
    });
  });

  it('switches Settings M3 segmented tabs, validates ModelsTab config, and renders backend-only modules in BundlesTab', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const doc: ConfigDocument = {
      providers: {
        openai: {
          apiType: 'openai-responses',
          base_url: 'https://api.openai.com/v1',
          api_key: 'sk-test',
          models: {
            'gpt-5': { id: 'gpt-5', context_length: 128000, max_output_tokens: 16384 },
          },
        },
      },
      model: 'gpt-5',
    };

    const bundles: BundleView[] = [
      {
        name: 'ride-std-persona',
        version: '0.1.0',
        enabled: true,
        declared: [],
        approved: [],
        pending: [],
        modules: ['ride-std-persona'],
        essential: false,
        order: 1,
        source: 'builtin',
        installed_at: '2026-12-07T00:00:00Z',
        last_error: null,
      },
      {
        name: 'ride-std-dispatch',
        version: '0.1.0',
        enabled: true,
        declared: [],
        approved: [],
        pending: [],
        modules: ['ride-std-dispatch'],
        essential: false,
        order: 2,
        source: 'builtin',
        installed_at: '2026-12-07T00:00:00Z',
        last_error: null,
      },
    ];

    const uiModules: SyncedUiModule[] = [
      {
        bundle: 'ride-std-persona',
        module: 'ride-std-persona',
        version: '0.1.0',
        ui: {
          trust: 'trusted',
          mode: 'esm',
          assets: 'ui',
          entry: 'ui/entry.js',
          capabilities: ['agent.read', 'ext_http:persona'],
          routes: [{ path: '/persona', title: 'Persona', placement: 'agent_action', icon: 'user' }],
          dev_url: null,
        },
        ui_sha256: 'sha-persona',
        cache_dir: null,
      },
    ];

    const bridge = makeBridge({
      getConfig: vi.fn().mockResolvedValue(doc),
    });

    render(
      <ToastProvider>
        <SettingsScreen
          bridge={bridge}
          theme="light"
          onChangeTheme={vi.fn().mockResolvedValue(undefined)}
          locale="en"
          onChangeLocale={vi.fn().mockResolvedValue(undefined)}
          bundles={bundles}
          uiModules={uiModules}
          onRefreshBundles={vi.fn().mockResolvedValue(undefined)}
          daemonUrl="http://127.0.0.1:17433"
          remoteUrl=""
          onOpenDaemonPage={vi.fn()}
          themeSnapshot={{ mode: 'light', tokens: {} }}
          isCompact={false}
          createSdkForModule={dummySdk}
          moduleContext={dummyContext}
        />
      </ToastProvider>,
    );

    expect(screen.getByTestId('settings-header')).not.toHaveAttribute('data-tauri-drag-region');
    await user.click(screen.getByRole('radio', { name: 'Models' }));
    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
      expect(screen.getByDisplayValue('https://api.openai.com/v1')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('save-config-btn'));
    await waitFor(() => {
      expect(bridge.saveConfig).toHaveBeenCalled();
    });

    await user.click(screen.getByRole('radio', { name: 'Bundles' }));
    await waitFor(() => {
      expect(screen.getByTestId('bundle-card-ride-std-persona')).toBeInTheDocument();
      expect(screen.getByTestId('bundle-card-ride-std-dispatch')).toBeInTheDocument();
      expect(screen.getByTestId('headless-modules-ride-std-dispatch')).toBeInTheDocument();
    });
  });

  it('renders ChatRow with M3 user bubble / single folded Thinking+Tool block and applies Measure-Once virtualizer height caching', async () => {
    await i18n.changeLanguage('en');

    const userRow: PromptView = {
      id: 'u-1',
      role: 'User',
      status: 'Complete',
      parts: [{ Content: { text: 'Check git status', image_sizes: [] } }],
      images: [],
      sender: null,
    };

    const assistantRow: PromptView = {
      id: 'a-1',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        { Thinking: { text: 'Inspecting working tree...', started_at: null, ended_at: null, ended: true } },
        {
          Tool: {
            call_id: 't-1',
            name: 'bash',
            verb: 'run',
            summary: 'git status',
            location: null,
            display_style: 'Code',
            tail_preview: false,
            arguments: '{"cmd":"git status"}',
            media: [],
            output: 'nothing to commit',
            stderr: null,
            exit_code: 0,
            status: 'Succeeded',
            started_at: null,
            elapsed_ms: 150,
          },
        },
        { Content: { text: 'Working tree is clean.', image_sizes: [] } },
      ],
      images: [],
      sender: null,
    };

    render(
      <div>
        <ChatRow row={userRow} agentId="agent-1" openState={{}} onToggleActivity={vi.fn()} />
        <ChatRow row={assistantRow} agentId="agent-1" openState={{}} onToggleActivity={vi.fn()} />
      </div>,
    );

    const bubble = screen.getByTestId('user-bubble');
    expect(bubble).toHaveTextContent('Check git status');
    expect(bubble.style.background).toContain('var(--md-sys-color-secondary-container)');
    expect(bubble.style.borderRadius).toBe('16px');

    const activityGroup = screen.getByTestId('activity-group');
    expect(activityGroup.style.background).toContain('var(--md-sys-color-surface-container)');
    expect(activityGroup.style.borderRadius).toBe('12px');
    expect(screen.getByText('Working tree is clean.')).toBeInTheDocument();

    // Measure-Once verification: mock viewport clientHeight/clientWidth + getBoundingClientRect so @tanstack/react-virtual renders and measures row 0 once
    cleanup();
    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight');
    const origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth');
    let row0MeasureCount = 0;
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 });
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 });
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (this.getAttribute('data-index') === '0') {
        row0MeasureCount += 1;
        return { width: 760, height: 142, top: 0, left: 0, bottom: 142, right: 760, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
      }
      return { width: 800, height: 600, top: 0, left: 0, bottom: 600, right: 800, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    };

    try {
      const promptAt = vi.fn().mockResolvedValue(assistantRow);
      const bridge = makeBridge({ rowCount: vi.fn().mockResolvedValue(1), promptAt });
      const live: LiveState = { busy: false, state_label: null, started: true, row_count: 1, inbox: [] };

      const { rerender } = render(
        <ToastProvider>
          <ChatScreen
            bridge={bridge}
            agents={sampleAgents}
            models={sampleModels}
            commands={sampleCommands}
            selectedAgentId="agent-1"
            liveState={live}
            conversationTick={{ seq: 1, step: { kind: 'whole' } }}
            uiModules={[]}
            themeSnapshot={{ mode: 'light', tokens: {} }}
            isCompact={false}
            onSelectAgent={vi.fn().mockResolvedValue(undefined)}
            onOpenSettings={vi.fn()}
            createSdkForModule={dummySdk}
            moduleContext={dummyContext}
          />
        </ToastProvider>,
      );

      await waitFor(() => {
        expect(promptAt).toHaveBeenCalledWith('agent-1', 0);
      });
      await waitFor(() => {
        expect(row0MeasureCount).toBeGreaterThanOrEqual(1);
      });
      const countAfterSettled = row0MeasureCount;

      // Re-rendering without invalidating row 0 must reuse cached Measure-Once height
      await act(async () => {
        rerender(
          <ToastProvider>
            <ChatScreen
              bridge={bridge}
              agents={sampleAgents}
              models={sampleModels}
              commands={sampleCommands}
              selectedAgentId="agent-1"
              liveState={live}
              conversationTick={{ seq: 1, step: { kind: 'whole' } }}
              uiModules={[]}
              themeSnapshot={{ mode: 'light', tokens: {} }}
              isCompact={false}
              onSelectAgent={vi.fn().mockResolvedValue(undefined)}
              onOpenSettings={vi.fn()}
              createSdkForModule={dummySdk}
              moduleContext={dummyContext}
            />
          </ToastProvider>,
        );
        await Promise.resolve();
      });
      expect(row0MeasureCount).toBe(countAfterSettled);
    } finally {
      HTMLElement.prototype.getBoundingClientRect = origGetRect;
      if (origClientHeight) {
        Object.defineProperty(HTMLElement.prototype, 'clientHeight', origClientHeight);
      }
      if (origClientWidth) {
        Object.defineProperty(HTMLElement.prototype, 'clientWidth', origClientWidth);
      }
    }
  });
});
