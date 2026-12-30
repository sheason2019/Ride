import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import en from '../i18n/en.json';
import zh from '../i18n/zh.json';
import { ChatApp } from '../chat/ChatApp';
import { installHttpApiMock, type MockStreamHandle } from './fixtures/httpMock';
import type { AgentView, ModelView, PeerSnapshot, PeerStreamPayload } from '../shared/types';

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: en },
      zh: { translation: zh },
    },
    lng: 'en',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  });
}

let activeMock: MockStreamHandle | null = null;

afterEach(() => {
  cleanup();
  localStorage.clear();
  activeMock?.restore();
  activeMock = null;
});

function makeSdk(
  rpcCall: (arg: { url: string; request: unknown }) => Promise<unknown>,
  initialStream: PeerStreamPayload[],
): RideModuleSdk {
  activeMock?.restore();
  activeMock = installHttpApiMock({
    onRpc: (request, url) => rpcCall({ url, request }),
    initialStream,
  });
  return {
    theme: {
      getSnapshot: () => ({ mode: 'light', nativeVibrancy: false }),
      onChange: () => () => {},
    },
    preferences: {
      get: () => ({ theme: 'system', locale: 'system' }),
      setTheme: vi.fn().mockResolvedValue({ theme: 'system', locale: 'system' }),
      setLocale: vi.fn().mockResolvedValue({ theme: 'system', locale: 'system' }),
      subscribe: vi.fn().mockReturnValue(() => {}),
    },
    navigation: {
      navigateApp: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
      getState: () => ({
        entries: [],
        activeModuleId: null,
        activeAppPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat',
        centralReady: true,
        connectionReady: true,
        centralLabel: 'Local',
        pendingModuleCount: 0,
      }),
      subscribeState: vi.fn().mockReturnValue(() => {}),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: () => () => {},
      getPlatform: () => 'linux',
      getLocale: () => 'en',
    },
  };
}

const CATALOG: ModelView[] = [
  { name: 'glm-5.3-flash', provider: 'zhipu', input: ['text'], effort: [] },
  { name: 'glm-5.4', provider: 'zhipu', input: ['text'], effort: [] },
];

const EMPTY_LIVE = {
  busy: false,
  state_label: null,
  started: false,
  row_count: 0,
  inbox: [],
};

describe('Explicit model selection and stale model guards in ChatApp', () => {
  it('highlights stale case-mismatched model, blocks send_chat, opens picker, and recovers after re-selection', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const staleAgent: AgentView = {
      id: 'agent-stale',
      name: 'agent-ce6eab76',
      model: 'GLM-5.3-flash',
      effort: null,
      description: null,
      avatar: null,
      state: 'Idle',
      state_label: 'idle',
      busy: false,
      failed: null,
      interrupted: false,
      usage: null,
      usage_parts: [],
      context_label: null,
      status_label: 'idle',
    };

    const requests: Record<string, unknown>[] = [];
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      requests.push(request);
      if (request.op === 'snapshot') {
        return {
          selected: 'agent-stale',
          agents: [staleAgent],
          models: CATALOG,
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: EMPTY_LIVE,
        } satisfies PeerSnapshot;
      }
      return { ok: true };
    });

    const sdk = makeSdk(rpcCall, [
      { type: 'agents', data: [staleAgent] },
      { type: 'models', data: CATALOG },
      { type: 'conversation_step', selected: 'agent-stale', step: 'Whole', live: EMPTY_LIVE },
    ]);

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdk} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'invalid');
      expect(chip).toHaveTextContent('GLM-5.3-flash');
      expect(chip).toHaveTextContent('Unavailable');
    });

    const input = screen.getByTestId('composer-input');
    await user.type(input, 'hello');
    expect(screen.getByTestId('send-btn')).toBeDisabled();

    await user.keyboard('{Enter}');
    await waitFor(() => {
      expect(screen.getByTestId('model-invalid-banner')).toBeInTheDocument();
    });
    expect(requests.some((r) => r.op === 'send_chat')).toBe(false);

    await user.click(screen.getByTestId('model-option-glm-5.3-flash'));
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.op === 'set_model' &&
            r.agent_id === 'agent-stale' &&
            r.model === 'glm-5.3-flash',
        ),
      ).toBe(true);
      expect(screen.getByTestId('model-chip')).toHaveAttribute('data-model-status', 'valid');
      expect(screen.getByTestId('send-btn')).toBeEnabled();
    });
  });

  it('defaults fresh New Agent drafts to the first available model and submits start_agent with it', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const requests: Record<string, unknown>[] = [];
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      requests.push(request);
      if (request.op === 'snapshot') {
        return {
          selected: null,
          agents: [],
          models: CATALOG,
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: EMPTY_LIVE,
        } satisfies PeerSnapshot;
      }
      if (request.op === 'start_agent') {
        return { id: 'agent-new' };
      }
      return { ok: true };
    });

    const sdk = makeSdk(rpcCall, [
      { type: 'agents', data: [] },
      { type: 'models', data: CATALOG },
      { type: 'conversation_step', selected: null, step: 'Whole', live: EMPTY_LIVE },
    ]);

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdk} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'valid');
      expect(chip).toHaveTextContent('glm-5.3-flash');
    });

    const input = screen.getByTestId('composer-input');
    await user.type(input, 'hi there');
    expect(screen.getByTestId('send-btn')).toBeEnabled();
    await user.keyboard('{Enter}');

    await waitFor(() => {
      expect(requests).toContainEqual(
        expect.objectContaining({
          op: 'start_agent',
          model: 'glm-5.3-flash',
          text: 'hi there',
        }),
      );
    });
    expect(JSON.parse(localStorage.getItem('ride.chat.lastModel') ?? '{}')).toEqual({
      model: 'glm-5.3-flash',
      effort: null,
    });
  });

  it('prefers last-used model from localStorage, then recent agent model, falling back to first model when removed', async () => {
    await i18n.changeLanguage('en');
    localStorage.setItem(
      'ride.chat.lastModel',
      JSON.stringify({ model: 'glm-5.4', effort: null }),
    );
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          selected: null,
          agents: [],
          models: CATALOG,
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: EMPTY_LIVE,
        } satisfies PeerSnapshot;
      }
      return { ok: true };
    });

    const sdk = makeSdk(rpcCall, [
      { type: 'agents', data: [] },
      { type: 'models', data: CATALOG },
      { type: 'conversation_step', selected: null, step: 'Whole', live: EMPTY_LIVE },
    ]);

    const { unmount } = render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdk} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'valid');
      expect(chip).toHaveTextContent('glm-5.4');
    });
    unmount();

    // Removed last-used model falls back to the most recent agent's valid model.
    localStorage.setItem(
      'ride.chat.lastModel',
      JSON.stringify({ model: 'deleted-model', effort: null }),
    );
    const recentAgent: AgentView = {
      id: 'agent-recent',
      name: 'recent',
      model: 'glm-5.4',
      effort: null,
      description: null,
      avatar: null,
      state: 'Idle',
      state_label: 'idle',
      busy: false,
      failed: null,
      interrupted: false,
      usage: null,
      usage_parts: [],
      context_label: null,
      status_label: 'idle',
    };
    const sdk2 = makeSdk(rpcCall, [
      { type: 'agents', data: [recentAgent] },
      { type: 'models', data: CATALOG },
      { type: 'conversation_step', selected: null, step: 'Whole', live: EMPTY_LIVE },
    ]);

    const rendered2 = render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdk2} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'valid');
      expect(chip).toHaveTextContent('glm-5.4');
    });
    rendered2.unmount();

    // When both last-used and agents are unavailable, fall back to models[0].
    const sdk3 = makeSdk(rpcCall, [
      { type: 'agents', data: [{ ...recentAgent, model: 'also-deleted' }] },
      { type: 'models', data: CATALOG },
      { type: 'conversation_step', selected: null, step: 'Whole', live: EMPTY_LIVE },
    ]);

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdk3} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'valid');
      expect(chip).toHaveTextContent('glm-5.3-flash');
    });
  });

  it('shows warning chip with "无可用模型" / "No models available" when catalog is empty and opens providers config on click', async () => {
    const user = userEvent.setup();
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') {
        return {
          selected: null,
          agents: [],
          models: [],
          commands: [],
          chrome_slots: [],
          panel_rows: [],
          live_state: EMPTY_LIVE,
        } satisfies PeerSnapshot;
      }
      if (request.op === 'list_configs') {
        return { modules: [] };
      }
      return { ok: true };
    });

    await i18n.changeLanguage('zh');
    const sdkZh = makeSdk(rpcCall, [
      { type: 'agents', data: [] },
      { type: 'models', data: [] },
      { type: 'conversation_step', selected: null, step: 'Whole', live: EMPTY_LIVE },
    ]);

    const { unmount } = render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdkZh} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'no_models');
      expect(chip).toHaveTextContent('无可用模型');
      expect(chip.className).toContain('bg-amber-500/15');
    });
    await user.type(screen.getByTestId('composer-input'), 'blocked');
    expect(screen.getByTestId('send-btn')).toBeDisabled();
    unmount();

    await i18n.changeLanguage('en');
    const sdkEn = makeSdk(rpcCall, [
      { type: 'agents', data: [] },
      { type: 'models', data: [] },
      { type: 'conversation_step', selected: null, step: 'Whole', live: EMPTY_LIVE },
    ]);

    render(
      <RideMotionProvider>
        <TooltipProvider>
          <ToastProvider>
            <div style={{ height: '600px', display: 'flex' }}>
              <ChatApp sdk={sdkEn} />
            </div>
          </ToastProvider>
        </TooltipProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      const chip = screen.getByTestId('model-chip');
      expect(chip).toHaveAttribute('data-model-status', 'no_models');
      expect(chip).toHaveTextContent('No models available');
      expect(chip.className).toContain('bg-amber-500/15');
    });

    await user.click(screen.getByTestId('model-chip'));
    await screen.findByTestId('module-config-screen');
  });
});
