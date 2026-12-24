import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ToastProvider, formatCjkSpacing } from '@ride/ui';
import {
  installNativeContextMenuGuard,
  type ModuleStreamEvent,
  type RideModuleContext,
  type RideModuleSdk,
} from '@ride/sdk';
import stdEn from '../i18n/en.json';
import stdZh from '../i18n/zh.json';
import { ChatRow } from '../chat/ChatRow';
import { ChatApp } from '../chat/ChatApp';
import { ModuleConfigView } from '../config/ModuleConfigView';
import {
  collectDraftIssues,
  draftToValue,
  fieldValueToDraft,
} from '../config/schemaTypes';
import {
  SAMPLE_MCP_ENTRY,
  SAMPLE_PROVIDERS_ENTRY,
} from './fixtures/configSchemas';
import type {
  AgentView,
  ClientSnapshot,
  ClientStreamPayload,
  ModelView,
  PromptView,
  SlashCommand,
} from '../shared/types';

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: stdEn },
      zh: { translation: stdZh },
    },
    lng: 'en',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  });
}

const dummyContext: RideModuleContext = {
  daemonConnected: true,
  moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
  routePath: '/',
  routeParams: {},
  theme: 'light',
  locale: 'en',
  nativeVibrancy: false,
};

function makeSdk(overrides: Partial<RideModuleSdk> = {}): RideModuleSdk {
  const listeners = new Set<(ev: ModuleStreamEvent<ClientStreamPayload>) => void>();
  const baseRpc = overrides.rpc?.call ?? vi.fn().mockResolvedValue({});
  const customSubscribe = overrides.stream?.subscribe;
  const emit = (payload: ClientStreamPayload) => {
    const ev: ModuleStreamEvent<ClientStreamPayload> = {
      subscription_id: '',
      id: 'init',
      channel: 'ghcr.io/sheason2019/ride-api/client#stream',
      payload,
    };
    for (const cb of listeners) cb(ev);
  };
  const pushSnapshot = async (cb: (ev: ModuleStreamEvent<ClientStreamPayload>) => void) => {
    try {
      const snap = await baseRpc<ClientSnapshot | null>({
        target: 'interface:ghcr.io/sheason2019/ride-api/client',
        request: { op: 'snapshot' },
      });
      if (!snap || typeof snap !== 'object' || !('agents' in snap)) return;
      const send = (payload: ClientStreamPayload) =>
        cb({
          subscription_id: '',
          id: 'init',
          channel: 'ghcr.io/sheason2019/ride-api/client#stream',
          payload,
        });
      send({ type: 'agents', data: snap.agents ?? [] });
      send({ type: 'models', data: snap.models ?? [] });
      send({ type: 'commands', data: snap.commands ?? [] });
      if (snap.chrome_slots) send({ type: 'chrome', data: snap.chrome_slots });
      send({
        type: 'conversation_step',
        selected: snap.selected ?? null,
        step: 'Whole',
        live: snap.live_state ?? {
          busy: false,
          state_label: null,
          started: false,
          row_count: 0,
          inbox: [],
        },
      });
    } catch {
      // ignore mocks without snapshot
    }
  };

  return {
    rpc: {
      call: async <Res = unknown>(opts: {
        target?: string;
        channel?: string | null;
        request: unknown;
      }) => {
        const res = await baseRpc<Res>(opts);
        const req = opts.request as { op?: string; agent_id?: string };
        if (req?.op === 'select' && req.agent_id) {
          const live = await baseRpc<ClientSnapshot['live_state'] | null>({
            target: opts.target,
            request: { op: 'live_state' },
          }).catch(() => null);
          if (live) {
            emit({
              type: 'conversation_step',
              selected: req.agent_id,
              step: 'Whole',
              live,
            });
          }
        }
        return res;
      },
    },
    stream: {
      subscribe: (opts, cb) => {
        const typedCb = cb as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
        listeners.add(typedCb);
        const innerUnsub = customSubscribe ? customSubscribe(opts, cb) : undefined;
        void pushSnapshot(typedCb);
        return () => {
          listeners.delete(typedCb);
          innerUnsub?.();
        };
      },
    },
    context: {
      get: vi.fn().mockResolvedValue(dummyContext),
      subscribe: () => () => {},
    },
    theme: { getSnapshot: () => ({ mode: 'light' }), onChange: () => () => {} },
    navigation: {
      getSubPath: () => '/',
      pushSubPath: vi.fn(),
      navigateApp: vi.fn().mockResolvedValue(undefined),
      navigateModule: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
    },
    media: {
      resolveUrl: vi.fn(async (scope: string, p: string) => `asset://${encodeURIComponent(scope)}/${p}`),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: (cb) => {
        cb({ top: 0, right: 0, bottom: 0, left: 0, ime: 0 }, { windowChromeTop: 0, keyboardAnimating: false });
        return () => {};
      },
      getPlatform: () => 'macos',
      getLocale: () => 'en',
    },
    ...Object.fromEntries(
      Object.entries(overrides).filter(([k]) => k !== 'rpc' && k !== 'stream'),
    ),
  };
}

const sampleAgents: AgentView[] = [
  {
    id: 'agent-1',
    name: 'Main Agent',
    model: 'claude-4',
    effort: 'medium',
    state: 'Idle',
    busy: false,
    failed: null,
    interrupted: false,
    state_label: 'idle',
    status_label: 'Idle',
    usage_parts: ['1.2k tok'],
    badges: [],
    context_label: null,
  },
  {
    id: 'agent-2',
    name: 'Research Subagent',
    model: 'claude-4',
    effort: null,
    state: 'Answering',
    busy: true,
    failed: null,
    interrupted: false,
    state_label: 'working',
    status_label: 'Answering',
    usage_parts: [],
    badges: [],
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
    scope: 'Agent',
    action: 'Agent',
  },
  {
    name: 'clear',
    usage: '/clear',
    description: 'Clear draft',
    scope: 'Agent',
    action: 'Agent',
  },
];

describe('Chat, Workspace, Models & Settings modules', () => {
  it('lazily fetches viewport + trailing rows via @tanstack/react-virtual, merges Thinking+Tool, handles Composer paste/slash/withdraw/interrupt, and opens generic chat.action slots', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    if (!URL.createObjectURL) {
      URL.createObjectURL = vi.fn(() => 'blob:mock-preview');
    }
    if (!URL.revokeObjectURL) {
      URL.revokeObjectURL = vi.fn();
    }

    const rowAt29: PromptView = {
      id: 'row-29',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        { Thinking: { text: 'Checking repo state...', ended: true, badges: [] } },
        {
          Tool: {
            call_id: 'call-1',
            name: 'bash',
            icon: 'terminal',
            label: 'Ran command',
            label_i18n: {},
            running_label: 'Running command',
            running_label_i18n: {},
            summary: 'git status',
            location: null,
            display_style: 'Code',
            tail_preview: false,
            arguments: '{"cmd":"git status"}',
            media: [],
            preview: 'clean tree',
            sections: [{ label: 'stdout', text: 'clean tree', tone: 'Muted' }],
            badges: [{ text: '420ms', live_since_ms: null, tone: 'Muted' }],
            status: 'Succeeded',
          },
        },
        { Content: { text: 'Repository is clean and ready.', image_sizes: [] } },
      ],
      images: [],
      badges: [],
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
          badges: [],
        } satisfies PromptView;
      }
      if (request.op === 'withdraw') {
        if (request.item_id === 'q1') {
          return null;
        }
        if (request.item_id === 'q3') {
          return { id: 'q3', text: 'third with media', media: ['asset:images/q.png'] };
        }
        return { text: 'queued follow-up', media: [] };
      }
      if (request.op === 'send_inbox_now') return { ok: true };
      if (request.op === 'upload_media_bytes') return { handle: 'asset:images/pasted.png' };
      return null;
    });

    const sdk = makeSdk({
      rpc: { call: rpcCall },
      stream: {
        subscribe: (_target, onEvent) => {
          streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
          return () => {};
        },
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
    expect(screen.queryByTestId('chat-toolbar')).not.toBeInTheDocument();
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

    // Slash completion in Composer
    const textarea = screen.getByTestId('composer-input') as HTMLTextAreaElement;
    await user.type(textarea, '/com');
    await waitFor(() => {
      expect(screen.getByText('/compact')).toBeInTheDocument();
    });
    await user.keyboard('{Tab}');
    expect(textarea.value).toBe('/compact ');

    // Dedicated Antigravity-style QueuedMessagesCard floats above composer-box inside composerDock;
    // pressing ArrowUp when empty withdraws newest item into composer
    const composerBox = screen.getByTestId('composer-box');
    const queuedCard = screen.getByTestId('composer-inbox');
    expect(composerDock.contains(queuedCard)).toBe(true);
    expect(composerBox.contains(queuedCard)).toBe(false);
    expect(screen.queryByTestId('inbox-banner')).toBeNull();
    expect(queuedCard).toHaveTextContent('Queued Messages');
    expect(queuedCard).toHaveTextContent('Sends after agent finishes working');
    expect(screen.getByTestId('inbox-count-badge')).toHaveTextContent('1');
    expect(queuedCard).toHaveTextContent('queued follow-up');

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
        'asset://agent-1/images/pasted.png',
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
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'client-events',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          live: { ...snapshot.live_state, busy: true },
          step: 'Live',
        },
      });
    });
    // Busy stream state with empty input replaces Send with Stop in the same action slot;
    // typing restores Send and clearing returns Stop.
    await screen.findByTestId('interrupt-btn');
    expect(screen.queryByTestId('send-btn')).toBeNull();

    await user.type(textarea, 'follow up');
    expect(screen.queryByTestId('interrupt-btn')).toBeNull();
    expect(screen.getByTestId('send-btn')).not.toBeDisabled();

    await user.clear(textarea);
    const restoredInterruptBtn = await screen.findByTestId('interrupt-btn');
    expect(screen.queryByTestId('send-btn')).toBeNull();
    await user.click(restoredInterruptBtn);
    expect(rpcCall).toHaveBeenCalledWith(
      expect.objectContaining({
        request: { op: 'interrupt', agent_id: 'agent-1' },
      }),
    );

    // QueuedMessagesCard supports collapsible header, per-item Delete, Send Now, and Edit (with media)
    act(() => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'client-events',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          live: {
            ...snapshot.live_state,
            busy: true,
            inbox: [
              { id: 'q1', text: 'first queued', media: [] },
              { id: 'q2', text: 'second queued', media: [] },
              { id: 'q3', text: 'third with media', media: ['asset:images/q.png'] },
            ],
          },
          step: 'Live',
        },
      });
    });
    expect(screen.getByTestId('inbox-count-badge')).toHaveTextContent('3');
    await user.click(screen.getByTestId('inbox-collapse-toggle'));
    expect(screen.queryByTestId('inbox-list')).toBeNull();
    await user.click(screen.getByTestId('inbox-collapse-toggle'));
    expect(screen.getByTestId('inbox-item-0')).toHaveTextContent('first queued');

    await user.click(screen.getByTestId('inbox-delete-0'));
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: { op: 'withdraw', agent_id: 'agent-1', item_id: 'q1' },
        }),
      );
    });
    expect(textarea.value).toBe('');

    await user.click(screen.getByTestId('inbox-send-now-1'));
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: { op: 'send_inbox_now', agent_id: 'agent-1', item_id: 'q2' },
        }),
      );
    });

    await user.click(screen.getByTestId('inbox-edit-2'));
    await waitFor(() => {
      expect(textarea.value).toBe('third with media');
      expect(screen.getByAltText('q.png')).toHaveAttribute('src', 'asset://agent-1/images/q.png');
    });

    // Scrolling away from bottom renders scroll-bottom-btn as an out-of-flow floating FAB above composer dock
    const viewport = screen.getByTestId('chat-scroll-viewport');
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, value: 1200 });
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, value: 500 });
    Object.defineProperty(viewport, 'scrollTop', { configurable: true, writable: true, value: 100 });
    fireEvent.scroll(viewport);

    const scrollBottomBtn = await screen.findByTestId('scroll-bottom-btn');
    const fabLayer = scrollBottomBtn.closest('[data-testid="scroll-bottom-fab-layer"]');
    expect(fabLayer).not.toBeNull();
    expect(fabLayer?.className).toContain('absolute');
    expect(fabLayer?.className).toContain('bottom-full');
    expect(scrollBottomBtn.closest('[data-testid="chat-composer-dock"]')).toBeNull();
    await user.click(scrollBottomBtn);
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();
  });

  it('pins chat viewport to the bottom when opening an agent with existing history even as rows load and expand asynchronously', async () => {
    await i18n.changeLanguage('en');

    const rpc = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          agents: [
            {
              id: 'agent-1',
              name: 'History Agent',
              model: 'claude-3-5-sonnet',
              busy: false,
            },
          ],
          models: [{ name: 'claude-3-5-sonnet', default: true }],
          commands: [],
          chrome_slots: [],
          selected: 'agent-1',
          live_state: {
            row_count: 25,
            busy: false,
            inbox: [],
            status: 'Idle',
          },
        };
      }
      if (request.op === 'row_count') {
        return 25;
      }
      if (request.op === 'prompt_at') {
        const idx = Number(request.index ?? 0);
        return {
          id: `row-${idx}`,
          role: idx % 2 === 0 ? 'User' : 'Assistant',
          status: 'Complete',
          badges: [],
          images: [],
          parts: [{ Content: { text: `Message ${idx}`, image_sizes: [] } }],
        };
      }
      return null;
    });

    const moduleSdk = makeSdk({
      rpc: { call: rpc },
    });

    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={moduleSdk} />
        </div>
      </ToastProvider>,
    );

    const viewport = await screen.findByTestId('chat-scroll-viewport');
    let currentScrollHeight = 3000;
    let currentScrollTop = 0;
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 500 });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => currentScrollHeight });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => currentScrollTop,
      set: (v: number) => {
        currentScrollTop = v;
      },
    });

    await waitFor(() => {
      expect(currentScrollTop).toBeGreaterThanOrEqual(3000);
    });
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();

    // Simulate rows expanding asynchronously after initial skeleton paint
    currentScrollTop = 2500;
    currentScrollHeight = 4800;
    fireEvent.scroll(viewport);
    expect(currentScrollTop).toBeGreaterThanOrEqual(4800);
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();

    // Explicit upward user scroll still reveals scroll-bottom-btn and unpins
    fireEvent.wheel(viewport, { deltaY: -120 });
    currentScrollTop = 400;
    fireEvent.scroll(viewport);
    const btn = await screen.findByTestId('scroll-bottom-btn');
    await userEvent.click(btn);
    expect(currentScrollTop).toBeGreaterThanOrEqual(4800);
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();
  });

  it('unpins immediately on tiny upward micro-scroll during streaming and re-attaches when scrolling back to bottom', async () => {
    await i18n.changeLanguage('en');

    let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;
    let streamText = 'Initial token';
    const rpc = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          agents: [
            {
              id: 'agent-1',
              name: 'Streaming Agent',
              model: 'claude-3-5-sonnet',
              busy: true,
            },
          ],
          models: [{ name: 'claude-3-5-sonnet', default: true }],
          commands: [],
          chrome_slots: [],
          selected: 'agent-1',
          live_state: {
            row_count: 25,
            busy: true,
            state_label: 'answering',
            inbox: [],
            status: 'Answering',
          },
        };
      }
      if (request.op === 'row_count') return 25;
      if (request.op === 'prompt_at') {
        const idx = Number(request.index ?? 0);
        return {
          id: `row-${idx}`,
          role: idx % 2 === 0 ? 'User' : 'Assistant',
          status: idx === 24 ? 'Streaming' : 'Complete',
          badges: [],
          images: [],
          parts: [{ Content: { text: idx === 24 ? streamText : `Message ${idx}`, image_sizes: [] } }],
        };
      }
      return null;
    });

    const sdk = makeSdk({
      rpc: { call: rpc },
      stream: {
        subscribe: (_target, onEvent) => {
          streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
          return () => {};
        },
      },
    });

    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    const viewport = await screen.findByTestId('chat-scroll-viewport');
    let currentScrollHeight = 3000;
    let currentScrollTop = 0;
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => 500 });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => currentScrollHeight });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => currentScrollTop,
      set: (v: number) => {
        currentScrollTop = Math.min(Math.max(0, v), Math.max(0, currentScrollHeight - 500));
      },
    });

    await waitFor(() => {
      expect(currentScrollTop).toBe(2500);
    });

    // Tiny upward micro-scroll (only 12px away from bottom, well inside the 40px FAB threshold)
    fireEvent.wheel(viewport, { deltaY: -12 });
    currentScrollTop = 2488;
    fireEvent.scroll(viewport);

    // Streaming continues growing the list; viewport MUST NOT snap back down
    for (const [nextHeight, nextText] of [
      [3030, 'Initial token growing'],
      [3080, 'Initial token growing much taller'],
    ] as const) {
      streamText = nextText;
      currentScrollHeight = nextHeight;
      await act(async () => {
        streamHandler?.({
          subscription_id: 's1',
          id: 'ghcr.io/sheason2019/ride-std-client',
          channel: 'ghcr.io/sheason2019/ride-api/client#stream',
          payload: {
            type: 'conversation_step',
            selected: 'agent-1',
            step: { Rows: { listing: 25, changed: [24] } },
            live: { busy: true, state_label: 'answering', started: true, row_count: 25, inbox: [] },
          },
        });
        await Promise.resolve();
      });
      expect(currentScrollTop).toBe(2488);
    }

    fireEvent.scroll(viewport);
    expect(await screen.findByTestId('scroll-bottom-btn')).toBeInTheDocument();

    // Scrolling back down into the bottom 12px re-attaches auto-follow
    fireEvent.wheel(viewport, { deltaY: 80 });
    currentScrollTop = 2574;
    fireEvent.scroll(viewport);
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();

    currentScrollHeight = 3140;
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 25, changed: [24] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 25, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(currentScrollTop).toBe(2640);
    });
  });

  it('keeps streaming chat row mounted without flashing loading placeholder and coalesces concurrent refreshes', async () => {
    await i18n.changeLanguage('en');

    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight');
    const origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth');
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 });
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 });
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (this.getAttribute('data-index') !== null) {
        return { width: 760, height: 120, top: 0, left: 0, bottom: 120, right: 760, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
      }
      return { width: 800, height: 600, top: 0, left: 0, bottom: 600, right: 800, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    };

    try {
      const snapshot: ClientSnapshot = {
        agents: sampleAgents,
        models: sampleModels,
        commands: [],
        selected: 'agent-1',
        live_state: {
          busy: true,
          state_label: null,
          started: true,
          row_count: 2,
          inbox: [],
        },
      };

      const row0: PromptView = {
        id: 'row-0',
        role: 'User',
        status: 'Complete',
        parts: [{ Content: { text: 'Hello', image_sizes: [] } }],
        images: [],
        badges: [],
      };

      let row1FetchCount = 0;
      let resolveInFlight: ((row: PromptView) => void) | null = null;
      let resolveCoalesced: ((row: PromptView) => void) | null = null;
      let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;

      const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
        if (request.op === 'snapshot') return snapshot;
        if (request.op === 'row_count') return 2;
        if (request.op === 'prompt_at') {
          const idx = Number(request.index);
          if (idx === 0) return row0;
          if (idx === 1) {
            row1FetchCount += 1;
            if (row1FetchCount === 1) {
              return {
                id: 'row-1',
                role: 'Assistant',
                status: 'Streaming',
                parts: [{ Content: { text: 'Streaming chunk 1', image_sizes: [] } }],
                images: [],
                badges: [],
              } satisfies PromptView;
            }
            if (row1FetchCount === 2) {
              return await new Promise<PromptView>((resolve) => {
                resolveInFlight = resolve;
              });
            }
            return await new Promise<PromptView>((resolve) => {
              resolveCoalesced = resolve;
            });
          }
        }
        return null;
      });

      const sdk = makeSdk({
        rpc: { call: rpcCall },
        stream: {
          subscribe: (_target, onEvent) => {
            streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
            return () => {};
          },
        },
      });

      render(
        <ToastProvider>
          <ChatApp sdk={sdk} />
        </ToastProvider>,
      );

      const initialRowNode = await screen.findByTestId('chat-row-row-1');
      expect(screen.getByText('Streaming chunk 1')).toBeInTheDocument();

      // Emit moved delta for row 1 while its refresh prompt_at RPC is pending
      act(() => {
        streamHandler?.({
          subscription_id: 's1',
          id: 'ghcr.io/sheason2019/ride-std-client',
          channel: 'client-events',
          payload: {
            type: 'conversation_step',
            selected: 'agent-1',
            live: { ...snapshot.live_state },
            step: { Rows: { listing: 2, changed: [1] } },
          },
        });
      });

      await waitFor(() => {
        expect(row1FetchCount).toBe(2);
      });

      // Emit a second live delta before row1FetchCount===2 resolves; it must coalesce (not fire #3 yet)
      act(() => {
        streamHandler?.({
          subscription_id: 's1',
          id: 'ghcr.io/sheason2019/ride-std-client',
          channel: 'client-events',
          payload: {
            type: 'conversation_step',
            selected: 'agent-1',
            live: { ...snapshot.live_state },
            step: 'Live',
          },
        });
      });

      expect(row1FetchCount).toBe(2);
      expect(screen.getByTestId('chat-row-row-1')).toBe(initialRowNode);
      expect(screen.getByText('Streaming chunk 1')).toBeInTheDocument();
      expect(screen.queryByTestId('chat-row-skeleton')).not.toBeInTheDocument();

      await act(async () => {
        resolveInFlight?.({
          id: 'row-1',
          role: 'Assistant',
          status: 'Streaming',
          parts: [{ Content: { text: 'Streaming chunk 2', image_sizes: [] } }],
          images: [],
          badges: [],
        });
      });

      await waitFor(() => {
        expect(screen.getByText('Streaming chunk 2')).toBeInTheDocument();
        expect(row1FetchCount).toBe(3);
      });
      expect(screen.getByTestId('chat-row-row-1')).toBe(initialRowNode);

      await act(async () => {
        resolveCoalesced?.({
          id: 'row-1',
          role: 'Assistant',
          status: 'Complete',
          parts: [{ Content: { text: 'Streaming complete', image_sizes: [] } }],
          images: [],
          badges: [],
        });
      });

      await waitFor(() => {
        expect(screen.getByText('Streaming complete')).toBeInTheDocument();
      });
      expect(screen.getByTestId('chat-row-row-1')).toBe(initialRowNode);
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

  it('caches null returned by prompt_at for absorbed tool-result rows without rendering stuck skeleton or re-fetching', async () => {
    await i18n.changeLanguage('en');

    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight');
    const origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth');
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 });
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 });
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (this.getAttribute('data-index') !== null) {
        return { width: 760, height: 120, top: 0, left: 0, bottom: 120, right: 760, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
      }
      return { width: 800, height: 600, top: 0, left: 0, bottom: 600, right: 800, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
    };

    try {
      const snapshot: ClientSnapshot = {
        agents: sampleAgents,
        models: sampleModels,
        commands: [],
        selected: 'agent-1',
        live_state: { busy: false, state_label: null, started: true, row_count: 3, inbox: [] },
      };

      let absorbedFetchCount = 0;
      let resolveAbsorbed: ((row: PromptView | null) => void) | null = null;
      let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;

      const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
        if (request.op === 'snapshot') return snapshot;
        if (request.op === 'row_count') return 3;
        if (request.op === 'prompt_at') {
          const idx = Number(request.index);
          if (idx === 1) {
            absorbedFetchCount += 1;
            if (absorbedFetchCount === 1) {
              return await new Promise<PromptView | null>((resolve) => {
                resolveAbsorbed = resolve;
              });
            }
            return null;
          }
          return {
            id: `row-${idx}`,
            role: idx === 0 ? 'User' : 'Assistant',
            status: 'Complete',
            parts: [{ Content: { text: `Visible row ${idx}`, image_sizes: [] } }],
            images: [],
            badges: [],
          } satisfies PromptView;
        }
        return null;
      });

      const sdk = makeSdk({
        rpc: { call: rpcCall },
        stream: {
          subscribe: (_target, onEvent) => {
            streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
            return () => {};
          },
        },
      });

      render(
        <ToastProvider>
          <ChatApp sdk={sdk} />
        </ToastProvider>,
      );

      expect(await screen.findByText('Visible row 0')).toBeInTheDocument();
      expect(await screen.findByText('Visible row 2')).toBeInTheDocument();
      expect(screen.getByTestId('chat-row-skeleton')).toBeInTheDocument();
      expect(absorbedFetchCount).toBe(1);

      await act(async () => {
        resolveAbsorbed?.(null);
      });

      await waitFor(() => {
        expect(screen.queryByTestId('chat-row-skeleton')).not.toBeInTheDocument();
      });

      const absorbedSlot = document.querySelector('[data-index="1"]');
      expect(absorbedSlot).not.toBeNull();
      expect(absorbedSlot?.textContent).toBe('');

      // Emit an unrelated step on row 2; row 1 must stay cached as null and NOT re-fetch
      act(() => {
        streamHandler?.({
          subscription_id: 's1',
          id: 'ghcr.io/sheason2019/ride-std-client',
          channel: 'client-events',
          payload: {
            type: 'conversation_step',
            selected: 'agent-1',
            live: { ...snapshot.live_state },
            step: 'Live',
          },
        });
      });

      expect(absorbedFetchCount).toBe(1);
      expect(screen.queryByTestId('chat-row-skeleton')).not.toBeInTheDocument();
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

  it('deletes active agent in ChatApp AgentDrawer', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          agents: sampleAgents,
          models: sampleModels,
          commands: [],
          selected: 'agent-1',
          live_state: { busy: false, state_label: null, started: false, row_count: 0, inbox: [] },
        } satisfies ClientSnapshot;
      }
      if (request.op === 'delete_agent') {
        return 'agent-1';
      }
      return null;
    });
    const chatSdk = makeSdk({ rpc: { call: rpcCall } });

    const disposeGuard = installNativeContextMenuGuard();
    try {
      render(
        <ToastProvider>
          <ChatApp sdk={chatSdk} />
        </ToastProvider>,
      );

      // Default browser contextmenu is suppressed globally
      const blankCtx = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
      document.body.dispatchEvent(blankCtx);
      expect(blankCtx.defaultPrevented).toBe(true);

      await user.click(await screen.findByTestId('chat-agent-drawer-trigger'));
      await waitFor(() => {
        expect(screen.getByTestId('agent-drawer-item-agent-1')).toBeInTheDocument();
        expect(screen.getByTestId('agent-drawer-item-agent-2')).toBeInTheDocument();
      });
      // Inline delete buttons are removed from row layout and opened via context menu instead
      expect(screen.queryByTestId('delete-agent-agent-1')).toBeNull();

      fireEvent.contextMenu(screen.getByTestId('agent-drawer-item-agent-1'));
      await user.click(await screen.findByTestId('delete-agent-agent-1'));
      await user.click(await screen.findByTestId('confirm-delete-agent-btn'));

      await waitFor(() => {
        expect(rpcCall).toHaveBeenCalledWith(
          expect.objectContaining({
            request: { op: 'delete_agent', id: 'agent-1' },
          }),
        );
        expect(rpcCall).toHaveBeenCalledWith(
          expect.objectContaining({
            request: { op: 'unselect' },
          }),
        );
      });
    } finally {
      disposeGuard();
    }
  });

  it('renders ModuleConfigView sections vertically with jumpable TOC, hides inactive conditional fields, surfaces per-section issues, and saves multiple dirty modules over sdk.rpc.call', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const scrollIntoViewMock = vi.fn();
    const origScrollIntoView = HTMLElement.prototype.scrollIntoView;
    HTMLElement.prototype.scrollIntoView = scrollIntoViewMock;

    try {
      const configRpc = vi
        .fn()
        .mockImplementation(
          async ({ request }: { request: { op?: string; module_id?: string; value?: unknown } }) => {
            if (request?.op === 'list_configs') {
              return { modules: [SAMPLE_PROVIDERS_ENTRY, SAMPLE_MCP_ENTRY] };
            }
            if (request?.op === 'save_config') {
              if (request.module_id === SAMPLE_MCP_ENTRY.module_id) {
                return { ok: true, issues: [], value: request.value };
              }
              const provs = (request.value ?? {}) as Record<string, { base_url?: string }>;
              if (provs.openai?.base_url) {
                return { ok: true, issues: [], value: request.value };
              }
              return { ok: false, issues: ['provider `openai` has an empty base_url'] };
            }
            return {};
          },
        );

      const configSdk = makeSdk({
        rpc: { call: configRpc },
        context: {
          get: vi.fn().mockResolvedValue({ ...dummyContext, scope: 'settings' }),
          subscribe: () => () => {},
        },
      });

      render(
        <ToastProvider>
          <ModuleConfigView sdk={configSdk} initialSection="mcp" />
        </ToastProvider>,
      );

      await waitFor(() => {
        expect(screen.getByTestId('module-config-screen')).toBeInTheDocument();
        expect(screen.getByTestId('config-toc')).toBeInTheDocument();
        expect(screen.getByTestId('config-section-providers')).toBeInTheDocument();
        expect(screen.getByTestId('config-section-mcp')).toBeInTheDocument();
      });

      expect(screen.queryByRole('tablist')).toBeNull();
      const tocNav = screen.getByTestId('config-toc');
      expect(tocNav).toHaveAttribute('data-slot', 'glass-outline-nav');
      expect(tocNav.className).not.toContain('glass-pane-mosaic');
      const providersSection = screen.getByTestId('config-section-providers');
      const mcpSection = screen.getByTestId('config-section-mcp');
      expect(providersSection).toHaveAttribute('data-slot', 'glass-section');
      expect(mcpSection).toHaveAttribute('data-slot', 'glass-section');
      expect(formatCjkSpacing('添加MCP 服务')).toBe('添加 MCP 服务');
      expect(formatCjkSpacing('添加供应商')).toBe('添加供应商');
      expect(
        Boolean(providersSection.compareDocumentPosition(mcpSection) & Node.DOCUMENT_POSITION_FOLLOWING),
      ).toBe(true);
      // Short/unscrolled page: active marker stays on the section actually at the top reading line,
      // even when clicking a lower TOC item whose scrollIntoView cannot move scrollTop.
      expect(screen.getByTestId('config-toc-providers')).toHaveAttribute('aria-current', 'location');
      expect(screen.getByTestId('config-toc-mcp')).not.toHaveAttribute('aria-current');

      scrollIntoViewMock.mockClear();
      await user.click(screen.getByTestId('config-toc-mcp'));
      expect(scrollIntoViewMock).toHaveBeenCalled();
      expect(screen.getByTestId('config-toc-providers')).toHaveAttribute('aria-current', 'location');
      expect(screen.getByTestId('config-toc-mcp')).not.toHaveAttribute('aria-current');

      // When the viewport genuinely scrolls so MCP reaches the reading line, active moves to MCP.
      const viewport = screen.getByTestId('config-scroll-viewport');
      viewport.getBoundingClientRect = () => ({ top: 0 } as DOMRect);
      providersSection.getBoundingClientRect = () => ({ top: -220 } as DOMRect);
      mcpSection.getBoundingClientRect = () => ({ top: 84 } as DOMRect);
      Object.defineProperty(viewport, 'scrollTop', { value: 360, configurable: true });
      fireEvent.scroll(viewport);
      expect(screen.getByTestId('config-toc-mcp')).toHaveAttribute('aria-current', 'location');
      expect(screen.getByTestId('config-toc-providers')).not.toHaveAttribute('aria-current');

      // Scrolling back to top returns active strictly to the first section.
      Object.defineProperty(viewport, 'scrollTop', { value: 0, configurable: true });
      fireEvent.scroll(viewport);
      expect(screen.getByTestId('config-toc-providers')).toHaveAttribute('aria-current', 'location');
      expect(screen.getByTestId('config-toc-mcp')).not.toHaveAttribute('aria-current');

      // Expand existing stdio MCP entry `fs` and verify conditional `command` is visible while `url` is hidden.
      await user.click(screen.getByRole('button', { name: /expand mcp server fs/i }));
      expect(screen.getByDisplayValue('npx')).toBeInTheDocument();
      expect(screen.queryByPlaceholderText('https://example.com/mcp')).toBeNull();

      // Switch transport from Stdio -> Streamable HTTP; `command` disappears and `url` appears.
      await user.click(screen.getByRole('combobox'));
      await user.click(await screen.findByRole('option', { name: 'Streamable HTTP' }));
      expect(screen.queryByDisplayValue('npx')).toBeNull();
      const urlInput = screen.getByPlaceholderText('https://example.com/mcp');
      fireEvent.change(urlInput, { target: { value: 'https://mcp.example.com/rpc' } });

      await waitFor(() => {
        expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:save');
      });
      await user.click(screen.getByTestId('top-fab-action'));
      await waitFor(() => {
        expect(configRpc).toHaveBeenCalledWith({
          target: 'self',
          request: {
            op: 'save_config',
            module_id: SAMPLE_MCP_ENTRY.module_id,
            value: {
              fs: {
                enabled: true,
                type: 'http',
                url: 'https://mcp.example.com/rpc',
              },
            },
          },
        });
      });

      // Expand providers and verify backend validation issues render inside config-section-providers.
      await user.click(screen.getByRole('button', { name: /expand provider openai/i }));
      const baseUrlInput = screen.getByDisplayValue('https://api.openai.com/v1');
      fireEvent.change(baseUrlInput, { target: { value: '' } });
      await waitFor(() => {
        expect(screen.getByTestId('config-dirty-providers')).toBeInTheDocument();
        expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:save');
      });
      await user.click(screen.getByTestId('top-fab-action'));
      await waitFor(() => {
        expect(providersSection.querySelector('[data-testid="config-issues-banner"]')).toHaveTextContent(
          'provider `openai` has an empty base_url',
        );
      });

      // Edit both providers (valid URL) and MCP simultaneously, then save both in one click.
      configRpc.mockClear();
      fireEvent.change(baseUrlInput, { target: { value: 'https://api.openai.com/v2' } });
      await user.click(screen.getByRole('button', { name: /expand mcp server fs/i }));
      fireEvent.change(screen.getByPlaceholderText('https://example.com/mcp'), {
        target: { value: 'https://mcp.example.com/v2' },
      });
      await waitFor(() => {
        expect(screen.getByTestId('config-dirty-providers')).toBeInTheDocument();
        expect(screen.getByTestId('config-dirty-mcp')).toBeInTheDocument();
      });
      await user.click(screen.getByTestId('top-fab-action'));
      await waitFor(() => {
        expect(configRpc).toHaveBeenCalledWith(
          expect.objectContaining({
            request: expect.objectContaining({
              op: 'save_config',
              module_id: SAMPLE_PROVIDERS_ENTRY.module_id,
            }),
          }),
        );
        expect(configRpc).toHaveBeenCalledWith(
          expect.objectContaining({
            request: expect.objectContaining({
              op: 'save_config',
              module_id: SAMPLE_MCP_ENTRY.module_id,
            }),
          }),
        );
      });
    } finally {
      HTMLElement.prototype.scrollIntoView = origScrollIntoView;
    }
  });

  it('unifies integration and custom providers under a single Providers section with a dedicated Provider select gating custom protocol fields', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const rpcCall = vi
      .fn()
      .mockImplementation(
        async ({
          request,
        }: {
          request: { op?: string; module_id?: string; value?: unknown };
        }) => {
          if (request?.op === 'list_configs') {
            return { modules: [SAMPLE_PROVIDERS_ENTRY] };
          }
          if (request?.op === 'save_config') {
            return {
              ok: true,
              issues: [],
              value: {
                openai: {
                  integration: 'custom',
                  apiType: 'openai_responses',
                  base_url: 'https://api.openai.com/v1',
                  models: { 'gpt-5': { id: 'gpt-5-upstream', effort: ['high'] } },
                },
                zhipu: {
                  integration: 'zhipu',
                  api_key_configured: true,
                  api_key_hint: 'sk-...9988',
                },
                'kimi-work': {
                  integration: 'kimi',
                  api_key_configured: true,
                  api_key_hint: 'sk-...4321',
                },
              },
            };
          }
          return {};
        },
      );

    const sdk = makeSdk({
      rpc: { call: rpcCall },
      context: {
        get: vi.fn().mockResolvedValue({ ...dummyContext, scope: 'settings' }),
        subscribe: () => () => {},
      },
    });

    render(
      <ToastProvider>
        <ModuleConfigView sdk={sdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('config-section-providers')).toBeInTheDocument();
    });
    expect(screen.queryByTestId('config-section-integrations')).toBeNull();
    const provSection = screen.getByTestId('config-section-providers');
    expect(provSection).toHaveTextContent('Model Providers');
    expect(provSection).toHaveTextContent('openai');
    expect(provSection).toHaveTextContent('zhipu');

    // Collapsed summaries must omit hidden custom-only fields on integration rows.
    const openaiExpandBtn = screen.getByRole('button', { name: /expand provider openai/i });
    const zhipuExpandBtn = screen.getByRole('button', { name: /expand provider zhipu/i });
    expect(openaiExpandBtn).toHaveTextContent('custom · openai_responses · https://api.openai.com/v1');
    expect(zhipuExpandBtn).toHaveTextContent('zhipu');
    expect(zhipuExpandBtn.textContent).not.toContain('openai_responses');
    expect(zhipuExpandBtn.textContent).not.toContain('openai_chat_complete');

    // Existing integration provider hides custom-only fields and preserves write-only secret hint.
    await user.click(zhipuExpandBtn);
    const zhipuKeyInput = screen.getByPlaceholderText(
      'Configured (sk-...9988) · leave blank to keep',
    ) as HTMLInputElement;
    expect(zhipuKeyInput.value).toBe('');
    expect(screen.queryByPlaceholderText('https://api.openai.com/v1')).toBeNull();
    await user.click(screen.getByRole('button', { name: /collapse provider zhipu/i }));

    // Clicking "Add Provider" defaults to an official integration (custom protocol/URL hidden);
    // selecting Custom reveals Protocol/Base URL/Models, and switching to Kimi hides them again.
    await user.click(screen.getByTestId('add-entry-btn-0'));
    const nameInput = screen.getByPlaceholderText('e.g. openai, anthropic, zhipu');
    fireEvent.change(nameInput, { target: { value: 'kimi-work' } });
    expect(screen.queryByPlaceholderText('https://api.openai.com/v1')).toBeNull();

    await user.click(screen.getByRole('combobox'));
    expect(await screen.findByRole('option', { name: 'Zhipu (GLM Coding Plan)' })).toBeInTheDocument();
    expect(screen.getByRole('option', { name: 'MiniMax (M Plan)' })).toBeInTheDocument();
    await user.click(screen.getByRole('option', { name: 'Custom' }));
    expect(screen.getByPlaceholderText('https://api.openai.com/v1')).toBeInTheDocument();

    const comboboxes = screen.getAllByRole('combobox');
    await user.click(comboboxes[0]);
    await user.click(await screen.findByRole('option', { name: 'Kimi (Kimi Code)' }));
    expect(screen.queryByPlaceholderText('https://api.openai.com/v1')).toBeNull();

    const kimiKeyInput = screen.getByPlaceholderText('sk-...') as HTMLInputElement;
    fireEvent.change(kimiKeyInput, { target: { value: 'sk-kimi-secret-4321' } });

    // Also clear custom provider openai's write-only secret in the same unified save.
    await user.click(screen.getByRole('button', { name: /expand provider openai/i }));
    const clearButtons = Array.from(provSection.querySelectorAll('button')).filter((btn) =>
      btn.textContent?.includes('Clear key'),
    );
    expect(clearButtons).toHaveLength(1);
    await user.click(clearButtons[0]);

    await waitFor(() => {
      expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:save');
    });
    await user.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith({
        target: 'self',
        request: {
          op: 'save_config',
          module_id: SAMPLE_PROVIDERS_ENTRY.module_id,
          value: expect.objectContaining({
            openai: expect.objectContaining({
              integration: 'custom',
              apiType: 'openai_responses',
              clear_api_key: true,
            }),
            zhipu: expect.objectContaining({
              integration: 'zhipu',
              api_key_configured: true,
              api_key_hint: 'sk-...9988',
            }),
            'kimi-work': {
              integration: 'kimi',
              api_key: 'sk-kimi-secret-4321',
            },
          }),
        },
      });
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
      badges: [],
    };

    const assistantRow: PromptView = {
      id: 'a-1',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        { Thinking: { text: 'Inspecting working tree...', ended: true, badges: [] } },
        {
          Tool: {
            call_id: 't-1',
            name: 'bash',
            icon: 'terminal',
            label: 'Ran command',
            label_i18n: {},
            running_label: 'Running command',
            running_label_i18n: {},
            summary: 'git status',
            location: null,
            display_style: 'Code',
            tail_preview: false,
            arguments: '{"cmd":"git status"}',
            media: [],
            preview: 'nothing to commit',
            sections: [{ label: 'stdout', text: 'nothing to commit', tone: 'Muted' }],
            badges: [{ text: '150ms', live_since_ms: null, tone: 'Muted' }],
            status: 'Succeeded',
          },
        },
        { Content: { text: 'Working tree is clean.', image_sizes: [] } },
      ],
      images: [],
      badges: [],
    };

    const onToggleActivity = vi.fn();
    const rowRender = render(
      <div>
        <ChatRow row={userRow} agentId="agent-1" openState={{}} onToggleActivity={onToggleActivity} />
        <ChatRow row={assistantRow} agentId="agent-1" openState={{}} onToggleActivity={onToggleActivity} />
      </div>,
    );

    const bubble = screen.getByTestId('user-bubble');
    expect(bubble).toHaveTextContent('Check git status');
    expect(bubble.classList.contains('glass-mosaic-cobalt')).toBe(true);
    expect(bubble.style.background).toBe('');
    expect(bubble.style.borderRadius).toBe('');

    const thinkingBlock = screen.getByTestId('thinking-block');
    expect(thinkingBlock.classList.contains('glass-mosaic-card')).toBe(false);
    expect(thinkingBlock.style.boxShadow).toBe('');
    expect(thinkingBlock.closest('[data-testid="activity-group"]')).toBeNull();
    const thinkingTrigger = thinkingBlock.querySelector('button')!;
    const activityGroupBeforeExpand = screen.getByTestId('activity-group');
    const toolTrigger = activityGroupBeforeExpand.querySelector('button')!;
    const assistantRowEl = screen.getByTestId('chat-row-a-1');
    for (const trigger of [thinkingTrigger, toolTrigger]) {
      expect(trigger).toHaveClass('flex', 'items-center', 'py-1', 'leading-5', 'text-[12.5px]');
      expect(trigger).not.toHaveClass('inline-flex', 'py-0.5');
    }
    expect(thinkingBlock).not.toHaveClass('py-0.5');
    expect(activityGroupBeforeExpand).not.toHaveClass('py-0.5');
    expect(activityGroupBeforeExpand).toHaveClass('gap-2.5');
    expect(assistantRowEl).toHaveClass('gap-2.5', 'py-[5px]');
    fireEvent.click(thinkingTrigger);
    expect(onToggleActivity).toHaveBeenCalledWith('a-1:thinking:0');

    rowRender.rerender(
      <div>
        <ChatRow row={userRow} agentId="agent-1" openState={{ 'a-1:thinking:0': true }} onToggleActivity={onToggleActivity} />
        <ChatRow row={assistantRow} agentId="agent-1" openState={{ 'a-1:thinking:0': true }} onToggleActivity={onToggleActivity} />
      </div>,
    );
    expect(screen.getByText('Inspecting working tree...').closest('.ride-markdown-muted')).not.toBeNull();

    const emptyBadgesThinkingRow: PromptView = {
      id: 'a-no-time',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        {
          Thinking: {
            text: 'No extension badges',
            ended: true,
            badges: [],
          },
        },
      ],
      images: [],
      badges: [],
    };
    const emptyRender = render(
      <ChatRow row={emptyBadgesThinkingRow} agentId="agent-1" openState={{}} onToggleActivity={onToggleActivity} />,
    );
    expect(emptyRender.container.textContent).not.toMatch(/\b\d+(ms|s)\b/);
    emptyRender.unmount();

    const subSecondThinkingRow: PromptView = {
      id: 'a-short-think',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        {
          Thinking: {
            text: 'Brief reasoning',
            ended: true,
            badges: [{ text: '350ms', live_since_ms: null, tone: 'Muted' }],
          },
        },
        {
          Thinking: {
            text: 'Same-second reasoning',
            ended: true,
            badges: [{ text: '1ms', live_since_ms: null, tone: 'Muted' }],
          },
        },
      ],
      images: [],
      badges: [],
    };
    render(
      <ChatRow row={subSecondThinkingRow} agentId="agent-1" openState={{}} onToggleActivity={onToggleActivity} />,
    );
    expect(screen.getByText('350ms')).toBeInTheDocument();
    expect(screen.getByText('1ms')).toBeInTheDocument();

    const activityGroup = screen.getByTestId('activity-group');
    expect(activityGroup.classList.contains('glass-mosaic-card')).toBe(false);
    expect(activityGroup.style.boxShadow).toBe('');
    expect(activityGroup.style.background).toBe('');
    expect(activityGroup.style.borderRadius).toBe('');
    expect(screen.getByText('Working tree is clean.')).toBeInTheDocument();

    const tableRow: PromptView = {
      id: 'a-table',
      role: 'Assistant',
      status: 'Complete',
      parts: [{ Content: { text: '| Name | Role |\n| --- | --- |\n| Alice | Admin |', image_sizes: [] } }],
      images: [],
      badges: [],
    };
    rowRender.rerender(
      <ChatRow row={tableRow} agentId="agent-1" openState={{}} onToggleActivity={onToggleActivity} />,
    );
    const table = screen.getByRole('table');
    expect(table).toBeInTheDocument();
    expect(screen.getByText('Alice')).toBeInTheDocument();
    const tableWrapper = table.closest('[data-streamdown="table-wrapper"]');
    expect(tableWrapper?.querySelectorAll('button') ?? []).toHaveLength(0);

    // Measure-Once verification: mock viewport clientHeight/clientWidth + offsetHeight so @tanstack/react-virtual renders and caches row 0's measured height
    cleanup();
    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientHeight');
    const origClientWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'clientWidth');
    const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'offsetHeight');
    let row0MeasureCount = 0;
    Object.defineProperty(HTMLElement.prototype, 'clientHeight', { configurable: true, get: () => 600 });
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, get: () => 800 });
    Object.defineProperty(HTMLElement.prototype, 'offsetHeight', {
      configurable: true,
      get(this: HTMLElement) {
        if (this.getAttribute('data-index') === '0') {
          row0MeasureCount += 1;
          return 142;
        }
        return 600;
      },
    });
    HTMLElement.prototype.getBoundingClientRect = function () {
      if (this.getAttribute('data-index') === '0') {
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
      if (origOffsetHeight) {
        Object.defineProperty(HTMLElement.prototype, 'offsetHeight', origOffsetHeight);
      }
    }
  });

  it('re-selects active agent when stream subscription_id rotates and applies live agents and rows', async () => {
    let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;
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
      if (request.op === 'select') return null;
      if (request.op === 'live_state') {
        return {
          busy: true,
          state_label: 'answering',
          started: true,
          row_count: 2,
          inbox: [],
        } satisfies ClientSnapshot['live_state'];
      }
      if (request.op === 'row_count') return 2;
      if (request.op === 'prompt_at') {
        const idx = Number(request.index);
        return {
          id: `row-${idx}`,
          role: idx === 0 ? 'User' : 'Assistant',
          status: idx === 0 ? 'Complete' : 'Streaming',
          parts: [
            {
              Content: {
                text: idx === 0 ? 'Initial question' : 'Live streamed answer',
                image_sizes: [],
              },
            },
          ],
          images: [],
          badges: [],
        } satisfies PromptView;
      }
      return null;
    });

    const sdk = makeSdk({
      rpc: { call: rpcCall },
      stream: {
        subscribe: (_target, onEvent) => {
          streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
          return () => {};
        },
      },
    });

    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Main Agent');
    });

    // Initial stream delivery under sub-v1
    await act(async () => {
      streamHandler?.({
        subscription_id: 'sub-v1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: { type: 'agents', data: sampleAgents },
      });
      await Promise.resolve();
    });

    // Stream transparently re-subscribes under sub-v2 after target hot-swap and temporarily reports selected: null
    const newAgent: AgentView = {
      ...sampleAgents[0],
      id: 'agent-new',
      name: 'fresh-agent',
    };

    await act(async () => {
      streamHandler?.({
        subscription_id: 'sub-v2',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: null,
          step: 'Whole',
          live: { busy: false, state_label: null, started: false, row_count: 0, inbox: [] },
        },
      });
      await Promise.resolve();
    });

    // Should keep 'Main Agent' selected instead of flashing to draft/newAgent while reselecting
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Main Agent');
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: { op: 'select', agent_id: 'agent-1' },
        }),
      );
    });

    // New agent & live streamed row pushed on sub-v2 render cleanly
    await act(async () => {
      streamHandler?.({
        subscription_id: 'sub-v2',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: { type: 'agents', data: [...sampleAgents, newAgent] },
      });
      streamHandler?.({
        subscription_id: 'sub-v2',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: { op: 'prompt_at', agent_id: 'agent-1', index: 1 },
        }),
      );
    });

    fireEvent.click(screen.getByTestId('chat-agent-drawer-trigger'));
    expect(await screen.findByTestId('agent-drawer-item-agent-new')).toHaveTextContent('fresh-agent');
  });

  it('shows Pending, Thinking, Working, and Compacting activity footer at the bottom of chat viewport while busy', async () => {
    await i18n.changeLanguage('en');
    let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;
    let currentTrailingRow: PromptView = {
      id: 'row-0',
      role: 'User',
      status: 'Complete',
      parts: [{ Content: { text: 'Hello agent', image_sizes: [] } }],
      images: [],
      badges: [],
    };

    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          agents: sampleAgents,
          models: sampleModels,
          commands: sampleCommands,
          selected: 'agent-1',
          live_state: { busy: false, state_label: 'idle', started: true, row_count: 1, inbox: [] },
        } satisfies ClientSnapshot;
      }
      if (request.op === 'prompt_at') {
        return Number(request.index) === 0
          ? {
              id: 'row-0',
              role: 'User',
              status: 'Complete',
              parts: [{ Content: { text: 'Hello agent', image_sizes: [] } }],
              images: [],
              badges: [],
            }
          : currentTrailingRow;
      }
      return null;
    });

    const sdk = makeSdk({
      rpc: { call: rpcCall },
      stream: {
        subscribe: (_target, onEvent) => {
          streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
          return () => {};
        },
      },
    });

    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({ request: { op: 'prompt_at', agent_id: 'agent-1', index: 0 } }),
      );
    });
    expect(screen.queryByTestId('agent-activity-footer')).not.toBeInTheDocument();

    // Immediately after sending (after send_chat RPC resolves, before WS stream pushes busy),
    // sending stays latched so Pending… renders with no gap.
    fireEvent.change(screen.getByTestId('composer-input'), { target: { value: 'hi' } });
    await act(async () => {
      fireEvent.click(screen.getByTestId('send-btn'));
      await Promise.resolve();
    });
    expect(rpcCall).toHaveBeenCalledWith(
      expect.objectContaining({
        request: { op: 'send_chat', agent_id: 'agent-1', text: 'hi', media: [] },
      }),
    );
    const latchedFooter = await screen.findByTestId('agent-activity-footer');
    expect(latchedFooter).toHaveAttribute('data-phase', 'pending');
    expect(latchedFooter).toHaveTextContent('Pending…');

    // Busy before assistant emits any block -> Pending…
    currentTrailingRow = {
      id: 'row-1',
      role: 'Assistant',
      status: 'Streaming',
      parts: [],
      images: [],
      badges: [],
    };
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    const pendingFooter = await screen.findByTestId('agent-activity-footer');
    expect(pendingFooter).toHaveAttribute('data-phase', 'pending');
    expect(pendingFooter).toHaveTextContent('Pending…');
    expect(pendingFooter.closest('[data-testid="chat-scroll-viewport"]')).not.toBeNull();

    // Streaming unended thinking part -> Thinking…
    currentTrailingRow = {
      id: 'row-1',
      role: 'Assistant',
      status: 'Streaming',
      parts: [
        {
          Thinking: {
            text: 'Analyzing code',
            ended: false,
            badges: [{ text: null, live_since_ms: Date.now() - 2_000, tone: 'Muted' }],
          },
        },
      ],
      images: [],
      badges: [],
    };
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId('thinking-block')).toHaveTextContent('Thinking…');
      expect(screen.queryByTestId('agent-activity-footer')).not.toBeInTheDocument();
    });

    // Thinking ended, tool/reply active -> Working…
    currentTrailingRow = {
      id: 'row-1',
      role: 'Assistant',
      status: 'Streaming',
      parts: [
        {
          Thinking: {
            text: 'Analyzing code',
            ended: true,
            badges: [{ text: '1.0s', live_since_ms: null, tone: 'Muted' }],
          },
        },
        { Content: { text: 'Drafting response', image_sizes: [] } },
      ],
      images: [],
      badges: [],
    };
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId('thinking-block')).toHaveTextContent('Thinking');
      expect(screen.getByTestId('thinking-block')).not.toHaveTextContent('Thinking…');
      expect(screen.getByTestId('agent-activity-footer')).toHaveAttribute('data-phase', 'working');
      expect(screen.getByTestId('agent-activity-footer')).toHaveTextContent('Working…');
    });

    // Compacting -> Compacting context…
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: 'Live',
          live: { busy: true, state_label: 'compacting', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    expect(screen.getByTestId('agent-activity-footer')).toHaveAttribute('data-phase', 'compacting');
    expect(screen.getByTestId('agent-activity-footer')).toHaveTextContent('Compacting context…');

    // Settled -> footer disappears
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: 'Live',
          live: { busy: false, state_label: 'idle', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    expect(screen.queryByTestId('agent-activity-footer')).not.toBeInTheDocument();
  });

  it('stays pinned to bottom across Pending -> Thinking shrink -> formal Content streaming transition', async () => {
    await i18n.changeLanguage('en');

    let streamHandler: ((ev: ModuleStreamEvent<ClientStreamPayload>) => void) | null = null;
    let currentTrailingRow: PromptView = {
      id: 'row-1',
      role: 'Assistant',
      status: 'Streaming',
      parts: [],
      images: [],
      badges: [],
    };

    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          agents: sampleAgents,
          models: sampleModels,
          commands: sampleCommands,
          selected: 'agent-1',
          live_state: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        } satisfies ClientSnapshot;
      }
      if (request.op === 'row_count') return 2;
      if (request.op === 'prompt_at') {
        return Number(request.index) === 0
          ? {
              id: 'row-0',
              role: 'User',
              status: 'Complete',
              parts: [{ Content: { text: 'Tell me a story', image_sizes: [] } }],
              images: [],
              badges: [],
            }
          : currentTrailingRow;
      }
      return null;
    });

    const sdk = makeSdk({
      rpc: { call: rpcCall },
      stream: {
        subscribe: (_target, onEvent) => {
          streamHandler = onEvent as (ev: ModuleStreamEvent<ClientStreamPayload>) => void;
          return () => {};
        },
      },
    });

    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    const viewport = await screen.findByTestId('chat-scroll-viewport');
    let scrollHeight = 2184;
    let clientHeight = 600;
    let scrollTop = 1584;
    Object.defineProperty(viewport, 'clientHeight', { configurable: true, get: () => clientHeight });
    Object.defineProperty(viewport, 'scrollHeight', { configurable: true, get: () => scrollHeight });
    Object.defineProperty(viewport, 'scrollTop', {
      configurable: true,
      get: () => scrollTop,
      set: (value: number) => {
        scrollTop = Math.max(0, Math.min(value, Math.max(0, scrollHeight - clientHeight)));
      },
    });

    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({ request: { op: 'prompt_at', agent_id: 'agent-1', index: 1 } }),
      );
    });

    // Simulate initial pinned bottom state during Pending…
    fireEvent.scroll(viewport);
    expect(scrollTop).toBe(1584);

    // Pending… unmounts and Thinking mounts with shorter measured height (2184 -> 2108);
    // browser clamps scrollTop down (1584 -> 1508) with no user upward gesture.
    currentTrailingRow = {
      id: 'row-1',
      role: 'Assistant',
      status: 'Streaming',
      parts: [{ Thinking: { text: 'Thinking…', ended: false, badges: [] } }],
      images: [],
      badges: [],
    };
    scrollHeight = 2108;
    scrollTop = 1508;
    fireEvent.scroll(viewport);

    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });

    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();

    // Thinking finishes and formal Content streams in, growing scrollHeight 2108 -> 2450 -> 2800.
    // Because we never unpinned during the shrink, scrollTop must stay pinned at the bottom.
    currentTrailingRow = {
      id: 'row-1',
      role: 'Assistant',
      status: 'Streaming',
      parts: [
        { Thinking: { text: 'Done thinking', ended: true, badges: [] } },
        { Content: { text: 'Once upon a time...', image_sizes: [] } },
      ],
      images: [],
      badges: [],
    };
    scrollHeight = 2450;
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { Rows: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    expect(scrollTop).toBe(1850);
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();

    scrollHeight = 2800;
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: 'Live',
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    expect(scrollTop).toBe(2200);
    expect(screen.queryByTestId('scroll-bottom-btn')).not.toBeInTheDocument();
  });

  it('collectDraftIssues rejects empty and duplicate named_map keys', () => {
    const issues = collectDraftIssues(SAMPLE_PROVIDERS_ENTRY.root, [
      { idKey: '1', key: 'openai', fields: {} },
      { idKey: '2', key: ' openai ', fields: {} },
      { idKey: '3', key: '   ', fields: {} },
    ]);
    expect(issues.some((s) => s.includes('duplicate key `openai`'))).toBe(true);
    expect(issues.some((s) => s.includes('empty'))).toBe(true);
  });

  it('preserves undeclared pass-through config keys while stripping hidden conditional fields', () => {
    const providersWithPricing = {
      glm: {
        integration: 'custom',
        apiType: 'anthropic_messages',
        base_url: 'https://open.bigmodel.cn/api/anthropic',
        models: {
          'glm-5': {
            id: 'glm-5',
            context_length: 1000000,
            pricing: { input: 0.075, output: 0.25 },
          },
        },
      },
    };
    const providersDraft = fieldValueToDraft(SAMPLE_PROVIDERS_ENTRY.root, providersWithPricing);
    const providersRoundTrip = draftToValue(SAMPLE_PROVIDERS_ENTRY.root, providersDraft) as Record<
      string,
      { models: Record<string, { pricing?: unknown }> }
    >;
    expect(providersRoundTrip.glm.models['glm-5'].pricing).toEqual({
      input: 0.075,
      output: 0.25,
    });

    const mcpDirty = {
      fs: {
        enabled: true,
        type: 'stdio',
        command: 'npx',
        url: 'https://stale.example/mcp',
      },
    };
    const mcpDraft = fieldValueToDraft(SAMPLE_MCP_ENTRY.root, mcpDirty);
    const mcpRoundTrip = draftToValue(SAMPLE_MCP_ENTRY.root, mcpDraft) as Record<
      string,
      Record<string, unknown>
    >;
    expect(mcpRoundTrip.fs.command).toBe('npx');
    expect('url' in mcpRoundTrip.fs).toBe(false);
  });

  it('opens ModuleConfigView when typing /config with no active agent', async () => {
    cleanup();
    const user = userEvent.setup();
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          selected: null,
          agents: [],
          models: [],
          commands: [],
          live_state: { busy: false, state_label: null, started: false, row_count: 0, inbox: [] },
        } satisfies ClientSnapshot;
      }
      if (request.op === 'resolve_slash') {
        return {
          line: '/config providers',
          name: 'config',
          args: 'providers',
          scope: 'Local',
          action: 'Config',
        };
      }
      if (request.op === 'list_configs') {
        return { modules: [SAMPLE_PROVIDERS_ENTRY, SAMPLE_MCP_ENTRY] };
      }
      return { ok: true };
    });
    const sdk = makeSdk({ rpc: { call: rpcCall } });
    render(
      <ToastProvider>
        <div style={{ height: '600px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );
    const input = await screen.findByTestId('composer-input');
    await user.type(input, '/config providers{Enter}');
    await screen.findByTestId('module-config-screen');
    expect(rpcCall).not.toHaveBeenCalledWith(
      expect.objectContaining({ request: expect.objectContaining({ op: 'run_slash' }) }),
    );
    expect(rpcCall).not.toHaveBeenCalledWith(
      expect.objectContaining({ request: expect.objectContaining({ op: 'start_agent' }) }),
    );
  });
});
