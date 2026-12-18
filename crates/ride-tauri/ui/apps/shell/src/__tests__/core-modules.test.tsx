import { describe, expect, it, vi } from 'vitest';
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
import { ToastProvider } from '@ride/ui';
import {
  installNativeContextMenuGuard,
  type ModuleStreamEvent,
  type RideModuleContext,
  type RideModuleSdk,
} from '@ride/sdk';
import { ChatRow } from '../../../../../../ride-std/ui/src/chat/ChatRow';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import { MachinesApp } from '../../../../../../ride-std/ui/src/dispatch/MachinesApp';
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

const dummyContext: RideModuleContext = {
  daemonUrl: 'http://127.0.0.1:17433',
  daemonConnected: true,
  moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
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
            id: 'ghcr.io/sheason2019/ride-std-ext-persona',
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
    const slotBtn = await screen.findByTestId('chat-slot-action-ghcr.io/sheason2019/ride-std-ext-persona');
    await user.click(slotBtn);
    expect(openSlot).toHaveBeenCalledWith({
      slotId: 'ride-std.chat.action',
      target: 'ghcr.io/sheason2019/ride-std-ext-persona',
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
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'client-events',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          live: { ...snapshot.live_state, busy: true },
          step: { kind: 'live' },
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
          step: { kind: 'live' },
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
      expect(screen.getByAltText('q.png')).toHaveAttribute('src', 'ride-media://agent-1/images/q.png');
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
        sender: null,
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
                sender: null,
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
            step: { kind: 'moved', data: { listing: 2, changed: [1] } },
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
            step: { kind: 'live' },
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
          sender: null,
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
          sender: null,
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
            sender: null,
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
            step: { kind: 'live' },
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

  it('renders machines ext.http list in L2 MachinesApp and deletes active agent in ChatApp AgentDrawer', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const extHttp = vi.fn().mockResolvedValue({
      status: 200,
      headers: {},
      body: {
        machines: [
          { id: 'mac-mini', name: 'Build Node', os: 'macos', online: true, host: '10.0.0.5' },
        ],
      },
    });
    const machinesSdk = makeSdk({
      ext: { http: extHttp },
    });

    const { unmount } = render(
      <ToastProvider>
        <MachinesApp sdk={machinesSdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('machine-item-mac-mini')).toBeInTheDocument();
    });
    expect(extHttp).toHaveBeenCalledWith(
      expect.objectContaining({
        target: 'self',
        method: 'GET',
        path: '/machines',
      }),
    );
    unmount();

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
        return ['agent-1', 'agent-2'];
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

  it('validates L2 ModelsApp config over sdk.ext.http', async () => {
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

    const modelsSdk = makeSdk({
      ext: { http: modelsHttp },
      context: {
        get: vi.fn().mockResolvedValue({ ...dummyContext, scope: 'settings' }),
        subscribe: () => () => {},
      },
    });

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
        expect.objectContaining({
          target: 'self',
          method: 'PUT',
          path: '/config',
        }),
      );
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
    fireEvent.click(thinkingBlock.querySelector('button')!);
    expect(onToggleActivity).toHaveBeenCalledWith('a-1:thinking:0');

    rowRender.rerender(
      <div>
        <ChatRow row={userRow} agentId="agent-1" openState={{ 'a-1:thinking:0': true }} onToggleActivity={onToggleActivity} />
        <ChatRow row={assistantRow} agentId="agent-1" openState={{ 'a-1:thinking:0': true }} onToggleActivity={onToggleActivity} />
      </div>,
    );
    expect(screen.getByText('Inspecting working tree...').closest('.ride-markdown-muted')).not.toBeNull();

    const subSecondThinkingRow: PromptView = {
      id: 'a-short-think',
      role: 'Assistant',
      status: 'Complete',
      parts: [
        {
          Thinking: {
            text: 'Brief reasoning',
            started_at: '2026-12-18T11:35:01.100Z',
            ended_at: '2026-12-18T11:35:01.450Z',
            ended: true,
          },
        },
        {
          Thinking: {
            text: 'Same-second reasoning',
            started_at: '2026-12-18T11:35:01Z',
            ended_at: '2026-12-18T11:35:01Z',
            ended: true,
          },
        },
      ],
      images: [],
      sender: null,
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
      sender: null,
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
          sender: null,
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
          step: { kind: 'whole' },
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
          step: { kind: 'moved', data: { listing: 2, changed: [1] } },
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
      sender: null,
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
              sender: null,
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
      sender: null,
    };
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { kind: 'moved', data: { listing: 2, changed: [1] } },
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
            started_at: '2026-12-18T12:00:00.000Z',
            ended_at: null,
            ended: false,
          },
        },
      ],
      images: [],
      sender: null,
    };
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { kind: 'moved', data: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(screen.getByTestId('agent-activity-footer')).toHaveAttribute('data-phase', 'thinking');
      expect(screen.getByTestId('agent-activity-footer')).toHaveTextContent('Thinking…');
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
            started_at: '2026-12-18T12:00:00.000Z',
            ended_at: '2026-12-18T12:00:01.000Z',
            ended: true,
          },
        },
        { Content: { text: 'Drafting response', image_sizes: [] } },
      ],
      images: [],
      sender: null,
    };
    await act(async () => {
      streamHandler?.({
        subscription_id: 's1',
        id: 'ghcr.io/sheason2019/ride-std-client',
        channel: 'ghcr.io/sheason2019/ride-api/client#stream',
        payload: {
          type: 'conversation_step',
          selected: 'agent-1',
          step: { kind: 'moved', data: { listing: 2, changed: [1] } },
          live: { busy: true, state_label: 'answering', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    await waitFor(() => {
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
          step: { kind: 'live' },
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
          step: { kind: 'live' },
          live: { busy: false, state_label: 'idle', started: true, row_count: 2, inbox: [] },
        },
      });
      await Promise.resolve();
    });
    expect(screen.queryByTestId('agent-activity-footer')).not.toBeInTheDocument();
  });
});
