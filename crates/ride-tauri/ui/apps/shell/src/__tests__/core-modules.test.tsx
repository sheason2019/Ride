import { describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
import { ToastProvider } from '@ride/ui';
import type {
  BundleView,
  ModuleStreamEvent,
  RideModuleContext,
  RideModuleSdk,
  SyncedUiModule,
} from '@ride/sdk';
import type { HostBridge } from '../state/hostBridge';
import { SettingsScreen } from '../modules/settings/SettingsScreen';
import { ChatRow } from '../../../../../../ride-std/ui/src/chat/ChatRow';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import { WorkspaceApp } from '../../../../../../ride-std/ui/src/workspace/WorkspaceApp';
import { ModelsApp } from '../../../../../../ride-std/ui/src/models/ModelsApp';
import type {
  AgentView,
  ClientSnapshot,
  ClientStreamPayload,
  ConfigDocument,
  ModelView,
  PromptView,
  SlashCommand,
} from '../../../../../../ride-std/ui/src/shared/types';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    prefsLoad: vi.fn().mockResolvedValue({
      theme: 'light',
      locale: 'en',
      daemons: [],
      current: '',
      token: '',
    }),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundlesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 1, ui_module_count: 1 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

const dummyContext: RideModuleContext = {
  daemonUrl: 'http://127.0.0.1:17433',
  daemonConnected: true,
  moduleIdentity: { bundle: 'ride-std', module: 'ride-std-chat' },
  routePath: '/',
  routeParams: {},
  theme: 'light',
  locale: 'en',
  nativeVibrancy: false,
};

function makeSdk(overrides: Partial<RideModuleSdk> = {}): RideModuleSdk {
  return {
    ext: { http: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: {} }) },
    rpc: { call: vi.fn().mockResolvedValue({}) },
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
      subscribeInsets: (cb: (i: { top: number; right: number; bottom: number; left: number; ime: number }) => void) => { cb({ top: 0, right: 0, bottom: 0, left: 0, ime: 0 }); return () => {}; },
      getPlatform: () => 'macos',
      getLocale: () => 'en',
    },
    ...overrides,
  };
}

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

describe('Chat, Workspace, Models & Settings modules', () => {
  it('lazily fetches viewport + trailing rows via @tanstack/react-virtual, merges Thinking+Tool, handles Composer paste/slash/withdraw/interrupt, and opens generic chat.action slots', async () => {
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

    const snapshot: ClientSnapshot = {
      agents: sampleAgents,
      models: sampleModels,
      commands: sampleCommands,
      selected: 'agent-1',
      live_state: {
        busy: false,
        state_label: null,
        started: true,
        row_count: 30,
        inbox: [{ text: 'queued follow-up', media: [] }],
      },
    };

    let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;
    const promptAtIndices: number[] = [];
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') return snapshot;
      if (request.op === 'prompt_at') {
        const idx = Number(request.index);
        promptAtIndices.push(idx);
        if (idx === 29) return rowAt29;
        return {
          id: `row-${idx}`,
          role: idx % 2 === 0 ? 'User' : 'Assistant',
          status: 'Complete',
          parts: [{ Content: { text: `Message #${idx}`, image_sizes: [] } }],
          images: [],
          sender: null,
        } satisfies PromptView;
      }
      if (request.op === 'withdraw') return { text: 'queued follow-up' };
      if (request.op === 'upload_media_bytes') return { handle: 'asset:images/pasted.png' };
      return null;
    });

    const openSlot = vi.fn().mockResolvedValue(undefined);
    const sdk = makeSdk({
      rpc: { call: rpcCall },
      stream: {
        subscribe: (_target, onEvent) => {
          streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
          return () => {};
        },
      },
      slots: {
        list: vi.fn().mockResolvedValue([
          {
            bundle: 'ride-std',
            module: 'ride-std-persona',
            slot_id: 'ride-std.chat.action',
            title: 'Persona',
            route: '/persona',
            order: 10,
          },
        ]),
        open: openSlot,
        close: vi.fn().mockResolvedValue(undefined),
      },
    });

    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    // Wait for trailing active row (29) to be fetched lazily; middle rows are NOT fetched eagerly
    await waitFor(() => {
      expect(promptAtIndices).toContain(29);
    });
    expect(promptAtIndices.length).toBeLessThan(15);
    expect(screen.getByTestId('chat-toolbar')).not.toHaveAttribute('data-tauri-drag-region');
    expect(screen.queryByTestId('chat-header')).not.toBeInTheDocument();
    expect(screen.queryByTestId('new-chat-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chat-find-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chat-find-bar')).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'f', metaKey: true });
    fireEvent.keyDown(window, { key: 'f', ctrlKey: true });
    expect(screen.queryByTestId('chat-find-bar')).not.toBeInTheDocument();
    const chatScreen = screen.getByTestId('chat-screen');
    expect(chatScreen.className).toContain('h-full');
    expect(screen.getByTestId('chat-scroll-viewport').className).toContain('flex-1');
    expect(screen.getByTestId('chat-scroll-viewport').className).toContain('min-h-0');
    const composerDock = screen.getByTestId('chat-composer-dock');
    const dockSafeArea = composerDock.closest('[data-slot="safe-area"]') as HTMLElement | null;
    expect(dockSafeArea).not.toBeNull();
    expect(dockSafeArea?.className).toContain('shrink-0');
    expect(dockSafeArea?.className).toContain('ride-safe-area-keyboard');
    expect(dockSafeArea?.getAttribute('style') ?? '').toContain('--keyboard-height');
    expect(dockSafeArea?.getAttribute('style') ?? '').toContain(
      'min(var(--keyboard-height), 12px)',
    );
    expect(
      screen.queryAllByRole('button', { name: /new agent|新建 Agent/i }),
    ).toHaveLength(0);

    // Generic slot action button opens slot drawer with active agentId
    const slotBtn = await screen.findByTestId('chat-slot-action-ride-std-persona');
    await user.click(slotBtn);
    expect(openSlot).toHaveBeenCalledWith({
      slotId: 'ride-std.chat.action',
      bundle: 'ride-std',
      module: 'ride-std-persona',
      route: '/persona',
      params: { agentId: 'agent-1' },
      title: 'Persona',
    });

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
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: { op: 'withdraw', agent_id: 'agent-1' },
        }),
      );
      expect(textarea.value).toBe('queued follow-up');
    });
    await user.clear(textarea);

    // Clipboard image paste -> upload_media_bytes + preview chip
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
      expect(screen.getByAltText('paste.png')).toHaveAttribute(
        'src',
        'ride-media://agent-1/images/pasted.png',
      );
    });

    // Send message with attached image via rpc
    await user.type(textarea, 'Look at this screenshot');
    await user.click(screen.getByTestId('send-btn'));
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: {
            op: 'send_chat',
            agent_id: 'agent-1',
            text: 'Look at this screenshot',
            media: ['asset:images/pasted.png'],
          },
        }),
      );
    });

    // Busy stream state exposes interrupt button
    act(() => {
      streamHandler?.({
        subscription_id: 's1',
        bundle: 'ride-std',
        module: 'ride-std-client',
        channel: 'client-events',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          live: { ...snapshot.live_state, busy: true },
          step: { kind: 'live' },
        },
      });
    });
    const interruptBtn = await screen.findByTestId('interrupt-btn');
    await user.click(interruptBtn);
    expect(rpcCall).toHaveBeenCalledWith(
      expect.objectContaining({
        request: { op: 'interrupt', agent_id: 'agent-1' },
      }),
    );
  });

  it('renders Workspace agent hierarchy, subagent tree, and machines ext.http list in L2 WorkspaceApp', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const sdk = makeSdk({
      rpc: {
        call: vi.fn().mockResolvedValue({
          agents: sampleAgents,
          models: sampleModels,
          commands: [],
          selected: 'agent-1',
          live_state: { busy: false, state_label: null, started: false, row_count: 0, inbox: [] },
        } satisfies ClientSnapshot),
      },
      ext: {
        http: vi.fn().mockResolvedValue({
          status: 200,
          headers: {},
          body: {
            machines: [
              { id: 'mac-mini', name: 'Build Node', os: 'macos', online: true, host: '10.0.0.5' },
            ],
          },
        }),
      },
    });

    render(
      <ToastProvider>
        <WorkspaceApp sdk={sdk} />
      </ToastProvider>,
    );

    expect(screen.queryByTestId('workspace-header')).not.toBeInTheDocument();
    expect(screen.queryByTestId('workspace-new-chat-btn')).not.toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId('workspace-agent-agent-1')).toBeInTheDocument();
    });
    expect(screen.getByTestId('workspace-agent-agent-2')).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Collapse' }));
    expect(screen.queryByTestId('workspace-agent-agent-2')).not.toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Expand' }));
    expect(screen.getByTestId('workspace-agent-agent-2')).toBeInTheDocument();

    await waitFor(() => {
      expect(screen.getByTestId('machine-item-mac-mini')).toBeInTheDocument();
    });
  });

  it('validates L2 ModelsApp config over sdk.ext.http and renders dynamic settings_tab & BundlesTab in purified SettingsScreen', async () => {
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

    const modelsHttp = vi.fn().mockImplementation(async ({ method, path: reqPath }) => {
      if (method === 'GET' && reqPath === '/meta') {
        return {
          status: 200,
          headers: {},
          body: {
            efforts: ['low', 'medium', 'high'],
            api_types: ['openai-responses', 'anthropic'],
            default_api_type: 'openai-responses',
          },
        };
      }
      if (method === 'GET' && reqPath === '/config') {
        return { status: 200, headers: {}, body: doc };
      }
      if (reqPath === '/config/issues') {
        return { status: 200, headers: {}, body: { issues: [] } };
      }
      if (method === 'PUT' && reqPath === '/config') {
        return { status: 200, headers: {}, body: { issues: [] } };
      }
      return { status: 404, headers: {}, body: {} };
    });

    const modelsSdk = makeSdk({ ext: { http: modelsHttp } });

    render(
      <ToastProvider>
        <ModelsApp sdk={modelsSdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
      expect(screen.getByDisplayValue('https://api.openai.com/v1')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('save-config-btn'));
    await waitFor(() => {
      expect(modelsHttp).toHaveBeenCalledWith(
        expect.objectContaining({ module: 'self', method: 'PUT', path: '/config' }),
      );
    });

    cleanup();

    const bundles: BundleView[] = [
      {
        name: 'ride-std',
        version: '0.1.0',
        enabled: true,
        declared: [],
        approved: [],
        pending: [],
        modules: ['ride-std-persona', 'ride-std-dispatch'],
        essential: false,
        order: 1,
        source: 'builtin',
        installed_at: '2026-12-07T00:00:00Z',
        last_error: null,
      },
    ];

    const uiModules: SyncedUiModule[] = [
      {
        bundle: 'ride-std',
        module: 'ride-std-workspace',
        version: '0.1.0',
        ui: {
          trust: 'trusted',
          mode: 'iframe',
          assets: 'ui/models',
          entry: 'ui/models/index.html',
          capabilities: ['context.read', 'ext_http:self'],
          routes: [{ path: '/models', title: 'Models', placement: 'settings_tab', order: 10 }],
          dev_url: null,
        },
        ui_sha256: 'sha-models',
        cache_dir: null,
      },
    ];

    render(
      <ToastProvider>
        <SettingsScreen
          bridge={makeBridge()}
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
          createSdkForModule={() => makeSdk()}
          moduleContext={dummyContext}
        />
      </ToastProvider>,
    );

    expect(screen.getByTestId('settings-header')).not.toHaveAttribute('data-tauri-drag-region');
    await user.click(screen.getByRole('radio', { name: 'Models' }));
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-ride-std-workspace')).toBeInTheDocument();
    });

    await user.click(screen.getByRole('radio', { name: 'Bundles' }));
    await waitFor(() => {
      const card = screen.getByTestId('bundle-card-ride-std');
      expect(card).toBeInTheDocument();
      const headlessSection = screen.getByTestId('headless-modules-ride-std');
      expect(headlessSection).toBeInTheDocument();
      const modList = within(headlessSection).getByTestId('bundle-modules-list');
      expect(modList.tagName).toBe('UL');
      expect(within(modList).getAllByRole('listitem').map((li) => li.textContent)).toEqual([
        'ride-std-persona',
        'ride-std-dispatch',
      ]);
    });
  });

  it('SettingsScreen top padding clears both the FAB row and the raw top inset', async () => {
    await i18n.changeLanguage('en');
    render(
      <ToastProvider>
        <SettingsScreen
          bridge={makeBridge()}
          theme="light"
          onChangeTheme={vi.fn().mockResolvedValue(undefined)}
          locale="en"
          onChangeLocale={vi.fn().mockResolvedValue(undefined)}
          bundles={[]}
          uiModules={[]}
          onRefreshBundles={vi.fn().mockResolvedValue(undefined)}
          daemonUrl="http://127.0.0.1:17433"
          remoteUrl=""
          onOpenDaemonPage={vi.fn()}
          themeSnapshot={{ mode: 'light', tokens: {} }}
          isCompact={false}
          createSdkForModule={() => makeSdk()}
          moduleContext={dummyContext}
        />
      </ToastProvider>,
    );
    const settingsStyle = screen.getByTestId('settings-screen').style;
    expect(settingsStyle.paddingTop).toContain('--ride-chrome-top');
    expect(settingsStyle.paddingTop).toContain('--inset-top');
    // Bottom + landscape sides: the full-bleed scaffold consumes no
    // insets, so the scroller itself must clear nav bar, keyboard and
    // notch edges or bottom cards hide behind them.
    expect(settingsStyle.paddingBottom).toContain('--inset-bottom');
    expect(settingsStyle.paddingBottom).toContain('--keyboard-height');
    expect(settingsStyle.paddingLeft).toContain('--inset-left');
    expect(settingsStyle.paddingRight).toContain('--inset-right');
  });

  it('SettingsScreen tab switch resets the scroller to the top before the new tab paints', async () => {
    await i18n.changeLanguage('en');
    render(
      <ToastProvider>
        <SettingsScreen
          bridge={makeBridge()}
          theme="light"
          onChangeTheme={vi.fn().mockResolvedValue(undefined)}
          locale="en"
          onChangeLocale={vi.fn().mockResolvedValue(undefined)}
          bundles={[]}
          uiModules={[]}
          onRefreshBundles={vi.fn().mockResolvedValue(undefined)}
          daemonUrl="http://127.0.0.1:17433"
          remoteUrl=""
          onOpenDaemonPage={vi.fn()}
          themeSnapshot={{ mode: 'light', tokens: {} }}
          isCompact={false}
          createSdkForModule={() => makeSdk()}
          moduleContext={dummyContext}
        />
      </ToastProvider>,
    );
    const scroller = screen.getByTestId('settings-screen');
    scroller.scrollTop = 240;
    expect(scroller.scrollTop).toBe(240);

    fireEvent.click(screen.getByRole('radio', { name: 'Bundles' }));

    // The entering tab defines the scroller height from the first frame
    // (PageTransition popLayout); the layout effect must zero scrollTop
    // in the same commit so leftover depth never clamps mid-animation.
    expect(scroller.scrollTop).toBe(0);
    await waitFor(() => {
      expect(screen.queryByTestId('settings-general-tab')).not.toBeInTheDocument();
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
    expect(bubble.classList.contains('glass-mosaic-cobalt')).toBe(true);
    expect(bubble.style.background).toBe('');
    expect(bubble.style.borderRadius).toBe('');

    const activityGroup = screen.getByTestId('activity-group');
    expect(activityGroup.classList.contains('glass-mosaic-card')).toBe(true);
    expect(activityGroup.style.background).toBe('');
    expect(activityGroup.style.borderRadius).toBe('');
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
      const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
        if (request.op === 'snapshot') {
          return {
            agents: sampleAgents,
            models: sampleModels,
            commands: sampleCommands,
            selected: 'agent-1',
            live_state: { busy: false, state_label: null, started: true, row_count: 1, inbox: [] },
          } satisfies ClientSnapshot;
        }
        if (request.op === 'prompt_at') return assistantRow;
        return null;
      });
      const sdk = makeSdk({ rpc: { call: rpcCall } });

      const { rerender } = render(
        <ToastProvider>
          <ChatApp sdk={sdk} />
        </ToastProvider>,
      );

      await waitFor(() => {
        expect(rpcCall).toHaveBeenCalledWith(
          expect.objectContaining({
            request: { op: 'prompt_at', agent_id: 'agent-1', index: 0 },
          }),
        );
      });
      await waitFor(() => {
        expect(row0MeasureCount).toBeGreaterThanOrEqual(1);
      });
      const countAfterSettled = row0MeasureCount;

      // Re-rendering without invalidating row 0 must reuse cached Measure-Once height
      await act(async () => {
        rerender(
          <ToastProvider>
            <ChatApp sdk={sdk} />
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
