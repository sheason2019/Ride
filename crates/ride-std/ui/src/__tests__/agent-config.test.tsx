import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import en from '../i18n/en.json';
import zh from '../i18n/zh.json';
import { ChatApp } from '../chat/ChatApp';
import { ModuleConfigView } from '../config/ModuleConfigView';
import { SAMPLE_AGENT_PROFILE_ENTRY } from './fixtures/configSchemas';
import { installHttpApiMock, type MockStreamHandle } from './fixtures/httpMock';
import type { AgentView, ClientSnapshot, ClientStreamPayload } from '../shared/types';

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
  activeMock?.restore();
  activeMock = null;
});

function makeAgent(id: string, name: string): AgentView {
  return {
    id,
    name,
    model: 'gpt-5',
    effort: null,
    description: 'Primary assistant',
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
}

function makeChatSdk(
  rpcCall: ReturnType<typeof vi.fn>,
  streamPayloads: ClientStreamPayload[] = [],
): RideModuleSdk {
  activeMock?.restore();
  activeMock = installHttpApiMock({
    onRpc: (request, url) => rpcCall({ url, request }),
    initialStream: streamPayloads,
  });
  return {
    context: {
      get: vi.fn().mockResolvedValue({
        daemonConnected: true,
        moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
        routePath: '/chat',
        routeParams: {},
        theme: 'light',
        locale: 'en',
        nativeVibrancy: false,
      }),
      subscribe: vi.fn().mockReturnValue(() => {}),
    },
    theme: {
      getSnapshot: () => ({ mode: 'light', nativeVibrancy: false }),
      onChange: () => () => {},
    },
    state: {
      getSnapshot: () => ({}),
      get: () => undefined,
      load: vi.fn().mockResolvedValue({}),
      patch: vi.fn().mockResolvedValue({}),
      set: vi.fn().mockResolvedValue({}),
      subscribe: vi.fn().mockReturnValue(() => {}),
    },
    navigation: {
      getSubPath: () => '/chat',
      pushSubPath: vi.fn(),
      navigateApp: vi.fn().mockResolvedValue(undefined),
      navigateModule: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
      getState: vi.fn().mockResolvedValue({
        routes: [],
        activeNavKey: null,
        activeAppPath: '/chat',
        daemonReady: true,
        connectionReady: true,
        daemonLabel: 'Local',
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
      getPlatform: () => 'macos',
      getLocale: () => 'en',
    },
  };
}

describe('Agent-scoped dynamic config schema UI', () => {
  it('loads, saves, and reloads agent-scoped configs with agent_id in ModuleConfigView', async () => {
    await i18n.changeLanguage('en');
    const rpcCall = vi
      .fn()
      .mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
        if (request.op === 'list_configs') {
          return { modules: [SAMPLE_AGENT_PROFILE_ENTRY] };
        }
        if (request.op === 'save_config') {
          return { ok: true, issues: [], value: request.value };
        }
        return {};
      });
    const sdk = makeChatSdk(rpcCall);

    render(
      <RideMotionProvider>
        <ToastProvider>
          <ModuleConfigView sdk={sdk} agentId="agent-1" agentName="alpha" />
        </ToastProvider>
      </RideMotionProvider>,
    );

    const screenEl = await screen.findByTestId('module-config-screen');
    expect(screenEl).toHaveAttribute('data-config-scope', 'agent');
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Agent settings · alpha');
    expect(rpcCall).toHaveBeenCalledWith({
      url: '/api/config/rpc',
      request: { op: 'list_configs', agent_id: 'agent-1' },
    });

    const promptField = screen.getByPlaceholderText('Role, constraints, or tone for this agent…');
    fireEvent.change(promptField, { target: { value: 'Always answer in Rust.' } });

    const saveBtn = screen.getByTestId('top-fab-action');
    expect(saveBtn).toHaveAttribute('data-action-id', 'config:save');
    fireEvent.click(saveBtn);

    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith({
        url: '/api/config/rpc',
        request: {
          op: 'save_config',
          module_id: 'ghcr.io/sheason2019/ride-std-agent',
          agent_id: 'agent-1',
          value: {
            name: 'alpha',
            description: 'Primary assistant',
            system_prompt: 'Always answer in Rust.',
          },
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:reload');
    });

    rpcCall.mockClear();
    fireEvent.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith({
        url: '/api/config/rpc',
        request: { op: 'list_configs', agent_id: 'agent-1' },
      });
    });
  });

  it('opens agent config from clickable top-bar title capsule, AgentDrawer context menu, and /config agent', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const alpha = makeAgent('agent-1', 'alpha');
    const beta = makeAgent('agent-2', 'beta');

    const rpcCall = vi
      .fn()
      .mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
        if (request.op === 'snapshot') {
          return {
            selected: 'agent-1',
            agents: [alpha, beta],
            models: [{ name: 'gpt-5', provider: 'openai', default: true, input: ['text'], effort: [] }],
            commands: [],
            live_state: {
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
              inbox: [],
            },
          } satisfies ClientSnapshot;
        }
        if (request.op === 'list_configs') {
          return { modules: [SAMPLE_AGENT_PROFILE_ENTRY] };
        }
        if (request.op === 'resolve_slash') {
          return {
            line: '/config agent',
            name: 'config',
            args: 'agent',
            scope: 'Local',
            action: 'Config',
          };
        }
        return { ok: true };
      });

    const emptyLive = {
      busy: false,
      state_label: null,
      started: false,
      row_count: 0,
      inbox: [],
    };
    const sdk = makeChatSdk(rpcCall, [
      { type: 'agents', data: [alpha, beta] },
      { type: 'conversation_step', selected: 'agent-1', step: 'Whole', live: emptyLive },
    ]);
    render(
      <RideMotionProvider>
        <ToastProvider>
          <div style={{ height: '600px', display: 'flex' }}>
            <ChatApp sdk={sdk} />
          </div>
        </ToastProvider>
      </RideMotionProvider>,
    );

    const titleBtn = await screen.findByRole('button', { name: 'Configure agent' });
    expect(titleBtn).toHaveTextContent('alpha');
    await user.click(titleBtn);

    const configScreen = await screen.findByTestId('module-config-screen');
    expect(configScreen).toHaveAttribute('data-config-scope', 'agent');
    expect(configScreen.parentElement?.className).toContain('absolute');
    expect(configScreen.parentElement?.className).toContain('inset-0');
    expect(rpcCall).toHaveBeenCalledWith({
      url: '/api/config/rpc',
      request: { op: 'list_configs', agent_id: 'agent-1' },
    });

    await user.click(within(configScreen).getByTestId('top-fab-back'));
    await screen.findByTestId('chat-screen');
    await waitFor(() => {
      expect(screen.queryByTestId('module-config-screen')).not.toBeInTheDocument();
    });

    await user.click(screen.getByTestId('chat-agent-drawer-trigger'));
    const betaItem = await screen.findByTestId('agent-drawer-item-agent-2');
    fireEvent.contextMenu(betaItem);
    const configureBeta = await screen.findByTestId('configure-agent-agent-2');
    await user.click(configureBeta);

    const betaConfigScreen = await screen.findByTestId('module-config-screen');
    expect(rpcCall).toHaveBeenCalledWith({
      url: '/api/config/rpc',
      request: { op: 'list_configs', agent_id: 'agent-2' },
    });
    expect(within(betaConfigScreen).getByTestId('top-fab-title')).toHaveTextContent(
      'Agent settings · beta',
    );

    await user.click(within(betaConfigScreen).getByTestId('top-fab-back'));
    const composer = await screen.findByTestId('composer-input');
    await waitFor(() => {
      expect(screen.queryByTestId('module-config-screen')).not.toBeInTheDocument();
    });
    await user.type(composer, '/config agent{Enter}');

    const alphaConfigScreen = await screen.findByTestId('module-config-screen');
    expect(within(alphaConfigScreen).getByTestId('top-fab-title')).toHaveTextContent(
      'Agent settings · alpha',
    );
  });
});
