import fs from 'node:fs';
import path from 'node:path';
import { useState } from 'react';
import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider } from '@ride/ui';
import type {
  NavigationStateSnapshot,
  RideModuleSdk,
  RideShellPreferences,
} from '@ride/sdk';
import en from '../i18n/en.json';
import zh from '../i18n/zh.json';
import { AgentDrawer } from '../chat/AgentDrawer';
import { ChatApp } from '../chat/ChatApp';
import { ModuleConfigView } from '../config/ModuleConfigView';
import { SAMPLE_MCP_ENTRY, SAMPLE_PROVIDERS_ENTRY } from './fixtures/configSchemas';
import { installHttpApiMock, type MockStreamHandle } from './fixtures/httpMock';
import type { AgentView, LiveState, PeerStreamPayload } from '../shared/types';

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
  activeMock?.restore();
  activeMock = null;
});

function makeNavState(): NavigationStateSnapshot {
  return {
    routes: [
      {
        key: 'mod:ghcr.io/sheason2019/ride-std-chat:/chat',
        appPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat/chat',
        moduleId: 'ghcr.io/sheason2019/ride-std-chat',
        path: '/chat',
        title: 'Chat',
        placement: 'sidebar',
        icon: 'chat',
        order: 1,
        isDefault: true,
      },
    ],
    activeAppPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat/chat',
    activeNavKey: 'mod:ghcr.io/sheason2019/ride-std-chat:/chat',
    centralLabel: 'This device',
    centralReady: true,
    connectionReady: true,
    pendingModuleCount: 2,
  };
}

function makeGuestSdk(opts: {
  rpcCall?: (arg: { target?: string; request: unknown }) => Promise<unknown>;
  navigateApp?: ReturnType<typeof vi.fn>;
  goBack?: ReturnType<typeof vi.fn>;
  navState?: NavigationStateSnapshot;
  setTheme?: ReturnType<typeof vi.fn>;
  setLocale?: ReturnType<typeof vi.fn>;
  initialStream?: PeerStreamPayload[];
}): RideModuleSdk {
  const navState = opts.navState ?? makeNavState();
  const preferences: RideShellPreferences = { theme: 'light', locale: 'en' };
  const baseRpc = opts.rpcCall ?? vi.fn().mockResolvedValue({});
  activeMock?.restore();
  activeMock = installHttpApiMock({
    onRpc: (request, url) =>
      baseRpc({
        target: url === '/api/config/rpc' ? 'self' : 'interface:ghcr.io/sheason2019/ride-api/peer',
        request,
      }),
    initialStream: opts.initialStream,
  });
  return {
    theme: { getSnapshot: () => ({ mode: 'light' }), onChange: () => () => {} },
    navigation: {
      navigateApp: opts.navigateApp ?? vi.fn().mockResolvedValue(undefined),
      goBack: opts.goBack ?? vi.fn().mockResolvedValue(undefined),
      getState: () => navState,
      subscribeState: (cb) => {
        cb(navState);
        return () => {};
      },
    },
    preferences: {
      get: () => ({ ...preferences }),
      setTheme: vi.fn().mockImplementation(async (theme: RideShellPreferences['theme']) => {
        await opts.setTheme?.(theme);
        return { ...preferences, theme };
      }),
      setLocale: vi.fn().mockImplementation(async (locale: RideShellPreferences['locale']) => {
        await opts.setLocale?.(locale);
        return { ...preferences, locale };
      }),
      subscribe: (cb) => {
        cb({ ...preferences });
        return () => {};
      },
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: () => () => {},
      getPlatform: () => 'android',
      getLocale: () => 'en',
    },
  };
}

const mainAgent: AgentView = {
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
  usage: {
    input_tokens: 12000,
    output_tokens: 3400,
    cache_read_tokens: 4000,
    cache_write_tokens: 0,
    context_tokens: 11100,
    context_window: 1000000,
  },
  usage_parts: [],
  badges: [],
  context_label: '11.1k/1M',
};

const emptyLive: LiveState = {
  busy: false,
  state_label: null,
  started: false,
  row_count: 0,
  inbox: [],
};

describe('autonomous L2 top bars and navigation', () => {
  it('Chat renders its own L2TopBar, ChatNavDrawer, and AgentDrawer with layered z-index under scrims', async () => {
    await i18n.changeLanguage('en');
    const requests: Record<string, unknown>[] = [];
    const navigateApp = vi.fn().mockResolvedValue(undefined);
    const setTheme = vi.fn().mockResolvedValue(undefined);
    const setLocale = vi.fn().mockResolvedValue(undefined);
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      requests.push(request);
      return null;
    });
    const sdk = makeGuestSdk({
      rpcCall,
      navigateApp,
      setTheme,
      setLocale,
      initialStream: [
        { type: 'agents', data: [mainAgent] },
        {
          type: 'models',
          data: [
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
        },
        { type: 'commands', data: [] },
        { type: 'conversation_step', selected: 'agent-1', step: 'Whole', live: emptyLive },
      ],
    });

    render(
      <RideMotionProvider>
        <ToastProvider>
          <div style={{ height: '600px', display: 'flex' }}>
            <ChatApp sdk={sdk} />
          </div>
        </ToastProvider>
      </RideMotionProvider>,
    );

    const titleCapsule = await waitFor(() => {
      const el = screen.getByTestId('top-fab-title');
      expect(el).toHaveTextContent('Main Agent');
      return el;
    });
    expect(titleCapsule.tagName).toBe('BUTTON');
    expect(titleCapsule).toHaveAttribute('aria-label', 'Configure agent');
    expect(titleCapsule.className.split(/\s+/)).toContain('pointer-events-auto');

    const topBar = screen.getByTestId('l2-top-bar');
    const scrollViewport = screen.getByTestId('chat-scroll-viewport');
    const scrollSafeArea = scrollViewport.closest('[data-slot="safe-area"]') as HTMLElement | null;
    expect(scrollSafeArea).not.toBeNull();
    expect(scrollSafeArea?.style.paddingTop ?? '').toContain('--ride-window-chrome-top');
    expect(scrollSafeArea?.className ?? '').toContain('overflow-hidden');
    expect(scrollSafeArea).not.toContainElement(topBar);
    const navPanel = screen.getByTestId('nav-drawer-panel');
    const agentPanel = screen.getByTestId('agent-drawer-panel');
    expect(topBar.className.split(/\s+/)).toContain('z-30');
    expect(navPanel.className.split(/\s+/)).toContain('z-30');
    expect(agentPanel.className.split(/\s+/)).toContain('z-30');
    expect(navPanel).toHaveAttribute('data-state', 'closed');
    expect(screen.getByTestId('nav-drawer-scrim')).toHaveAttribute('data-state', 'closed');

    expect(screen.getByTestId('top-fab-pending-dot')).toBeInTheDocument();
    expect(screen.getByTestId('nav-badge-central')).toHaveTextContent('2');

    fireEvent.click(screen.getByTestId('top-fab-drawer-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('nav-drawer-content')).not.toHaveAttribute('aria-hidden', 'true');
    });
    expect(navPanel.className.split(/\s+/)).toContain('z-50');
    expect(screen.getByTestId('nav-drawer-scrim').className.split(/\s+/)).toContain('z-40');
    expect(navPanel).toHaveAttribute('data-state', 'open');
    expect(screen.getByTestId('nav-drawer-scrim')).toHaveAttribute('data-state', 'open');
    expect(topBar.className.split(/\s+/)).toContain('z-30');
    expect(agentPanel.className.split(/\s+/)).toContain('z-30');

    expect(screen.queryByTestId('nav-drawer-search')).not.toBeInTheDocument();
    expect(navPanel).toHaveTextContent('Ride');
    expect(
      Array.from(navPanel.querySelectorAll('span')).some((el) => el.textContent?.trim() === 'R'),
    ).toBe(false);
    fireEvent.click(screen.getByTestId('drawer-preferences-btn'));
    fireEvent.click(await screen.findByTestId('drawer-pref-theme-dark'));
    fireEvent.click(screen.getByTestId('drawer-pref-locale-zh'));
    expect(setTheme).toHaveBeenCalledWith('dark');
    expect(setLocale).toHaveBeenCalledWith('zh');

    fireEvent.click(screen.getByTestId('chat-agent-drawer-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('agent-drawer-content')).not.toHaveAttribute('aria-hidden', 'true');
    });
    expect(agentPanel.className.split(/\s+/)).toContain('z-50');
    expect(screen.getByTestId('agent-drawer-scrim').className.split(/\s+/)).toContain('z-40');
    expect(agentPanel).toHaveAttribute('data-state', 'open');
    expect(screen.getByTestId('agent-drawer-scrim')).toHaveAttribute('data-state', 'open');
    expect(navPanel.className.split(/\s+/)).toContain('z-30');
    expect(navPanel).toHaveAttribute('data-state', 'closed');
    expect(screen.getByTestId('agent-drawer-item-agent-1')).toHaveTextContent('Main Agent');

    const uiCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../ride-tauri/ui/packages/ui/src/styles/ui.css'),
      'utf8',
    );
    expect(uiCss).toContain('--glass-scrim-content-blur');

    fireEvent.click(screen.getByTestId('agent-drawer-new'));
    await waitFor(() => {
      expect(requests).toContainEqual(expect.objectContaining({ op: 'unselect' }));
    });
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('New agent');

    fireEvent.click(screen.getByTestId('top-fab-drawer-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('nav-drawer-content')).not.toHaveAttribute('aria-hidden', 'true');
    });
    fireEvent.click(screen.getByTestId('nav-drawer-module-config'));
    await waitFor(() => {
      expect(screen.getByTestId('module-config-screen')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('top-fab-back'));
    await waitFor(() => {
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
    });
  });

  it('dismisses AgentDrawer context menu on outside click without closing AgentDrawer, then closes AgentDrawer on the next outside click', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const onSelectAgent = vi.fn();

    function AgentDrawerHarness() {
      const [open, setOpen] = useState(true);
      return (
        <AgentDrawer
          open={open}
          onOpenChange={setOpen}
          agents={[mainAgent]}
          selectedAgentId="agent-1"
          onSelectAgent={onSelectAgent}
          onNewAgent={vi.fn()}
          onDeleteAgent={vi.fn().mockResolvedValue(undefined)}
        />
      );
    }

    render(
      <RideMotionProvider>
        <AgentDrawerHarness />
      </RideMotionProvider>,
    );

    const panel = screen.getByTestId('agent-drawer-panel');
    expect(panel).toHaveAttribute('data-state', 'open');

    fireEvent.contextMenu(screen.getByTestId('agent-drawer-item-agent-1'));
    await waitFor(() => {
      expect(screen.getByTestId('delete-agent-agent-1')).toBeInTheDocument();
      expect(document.querySelector('[data-slot="context-menu-content"][data-open]')).not.toBeNull();
    });

    await user.click(screen.getByTestId('agent-drawer-scrim'));

    await waitFor(() => {
      expect(document.querySelector('[data-slot="context-menu-content"][data-open]')).toBeNull();
    });
    expect(panel).toHaveAttribute('data-state', 'open');
    expect(onSelectAgent).not.toHaveBeenCalled();

    await user.click(screen.getByTestId('agent-drawer-scrim'));

    await waitFor(() => {
      expect(panel).toHaveAttribute('data-state', 'closed');
    });

    const uiCss = fs.readFileSync(
      path.resolve(import.meta.dirname, '../../../../ride-tauri/ui/packages/ui/src/styles/ui.css'),
      'utf8',
    );
    expect(uiCss).toContain('div[role="presentation"][data-base-ui-inert]:has(+ .z-60)');
    expect(uiCss).toContain('z-index: 59');
  });

  function makeConfigRpc() {
    return vi
      .fn()
      .mockImplementation(async ({ request }: { request: { op?: string; value?: unknown } }) => {
        if (request?.op === 'list_configs') {
          return { modules: [SAMPLE_PROVIDERS_ENTRY] };
        }
        if (request?.op === 'save_config') {
          return { ok: true, issues: [], value: request.value };
        }
        if (request?.op === 'reload_configs') {
          return { modules: [SAMPLE_PROVIDERS_ENTRY], changed_sections: [] };
        }
        return {};
      });
  }

  it('ModuleConfigView renders Back + Title + Reload/Save TopFabs and handles save cleanly', async () => {
    await i18n.changeLanguage('en');
    const goBack = vi.fn().mockResolvedValue(undefined);
    const rpcCall = makeConfigRpc();
    const sdk = makeGuestSdk({ rpcCall, goBack });

    render(
      <RideMotionProvider>
        <ToastProvider>
          <ModuleConfigView sdk={sdk} />
        </ToastProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('module-config-screen')).toBeInTheDocument();
    });
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Model Providers');
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:reload');

    fireEvent.click(screen.getByTestId('top-fab-back'));
    expect(goBack).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: /add provider/i }));
    await waitFor(() => {
      expect(screen.getByText('Untitled Provider')).toBeInTheDocument();
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:save');

    fireEvent.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(screen.getAllByText(/empty provider name/i).length).toBeGreaterThan(0);
    });
    expect(rpcCall).not.toHaveBeenCalledWith(
      expect.objectContaining({ request: expect.objectContaining({ op: 'save_config' }) }),
    );

    const keyInput = screen.getByPlaceholderText('e.g. openai, anthropic, zhipu');
    fireEvent.change(keyInput, { target: { value: 'anthropic' } });
    fireEvent.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({ request: expect.objectContaining({ op: 'save_config' }) }),
      );
    });
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:reload');
    });
  });

  it('replaces native select and checkbox controls in ModuleConfigView with shadcn Select and Switch', async () => {
    await i18n.changeLanguage('en');
    const sdk = makeGuestSdk({
      rpcCall: vi.fn().mockImplementation(async ({ request }: { request: { op?: string } }) => {
        if (request?.op === 'list_configs') {
          return { modules: [SAMPLE_MCP_ENTRY] };
        }
        return {};
      }),
    });

    const { container } = render(
      <ToastProvider>
        <ModuleConfigView sdk={sdk} />
      </ToastProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('module-config-screen')).toBeInTheDocument();
    });
    await userEvent.click(screen.getByRole('button', { name: /expand mcp server fs/i }));
    expect(container.querySelector('select')).toBeNull();
    expect(screen.getByRole('combobox')).toBeInTheDocument();
    expect(container.querySelector('[data-slot="switch"]')).not.toBeNull();
  });

  it('collapses existing named_map entries by default and expands newly added ones', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const sdk = makeGuestSdk({
      rpcCall: makeConfigRpc(),
    });

    const { container } = render(
      <ToastProvider>
        <ModuleConfigView sdk={sdk} />
      </ToastProvider>,
    );
    await waitFor(() => {
      expect(screen.getByTestId('module-config-screen')).toBeInTheDocument();
    });
    expect(container.querySelector('.glass-pane-amethyst')).toBeNull();

    const namePlaceholder = 'e.g. gpt-5.4, claude-sonnet-4-5';
    expect(screen.queryByPlaceholderText(namePlaceholder)).toBeNull();

    await user.click(screen.getByRole('button', { name: /expand provider openai/i }));
    expect(screen.queryByPlaceholderText(namePlaceholder)).toBeNull();

    await user.click(screen.getByRole('button', { name: /expand model gpt-5/i }));
    const nameInput = screen.getByPlaceholderText(namePlaceholder) as HTMLInputElement;
    expect(nameInput.value).toBe('gpt-5');
    expect(
      (screen.getByPlaceholderText('Defaults to model name') as HTMLInputElement).value,
    ).toBe('gpt-5-upstream');

    await user.click(screen.getByRole('button', { name: /collapse model gpt-5/i }));
    expect(screen.queryByPlaceholderText(namePlaceholder)).toBeNull();

    await user.click(screen.getByRole('button', { name: /add model/i }));
    const newNameInput = screen.getByPlaceholderText(namePlaceholder) as HTMLInputElement;
    expect(newNameInput.value).toBe('');
    expect(screen.getAllByPlaceholderText(namePlaceholder)).toHaveLength(1);
  });

  it('mountRideModule reconciles host locale when ride:env arrives while i18n language setup is in flight', async () => {
    const { mountRideModule } = await import('../shared/bootstrap');
    await i18n.changeLanguage('en');

    const rootEl = document.createElement('div');
    rootEl.id = 'root';
    document.body.appendChild(rootEl);

    const originalParentDescriptor = Object.getOwnPropertyDescriptor(window, 'parent');
    let parentWindow!: Window;
    const origChangeLanguage = i18n.changeLanguage.bind(i18n);
    let intercepted = false;
    const changeSpy = vi.spyOn(i18n, 'changeLanguage').mockImplementation(async (lng, cb) => {
      if (!intercepted) {
        intercepted = true;
        // Simulate host ride:env arriving while the initial await i18n.changeLanguage('en') is still pending.
        window.dispatchEvent(
          new MessageEvent('message', {
            data: {
              type: 'ride:env',
              theme: { mode: 'dark' },
              locale: 'zh',
              platform: 'macos',
            },
            origin: 'http://tauri.localhost',
            source: parentWindow,
          }),
        );
      }
      return origChangeLanguage(lng, cb);
    });

    parentWindow = { postMessage: vi.fn() } as unknown as Window;
    Object.defineProperty(window, 'parent', { configurable: true, value: parentWindow });

    let capturedSdk: RideModuleSdk | null = null;
    try {
      await mountRideModule((sdk) => {
        capturedSdk = sdk;
        return <div data-testid="mounted-locale">{i18n.language}</div>;
      });
      expect(i18n.language).toBe('zh');
      expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
    } finally {
      (capturedSdk as RideModuleSdk | null)?.dispose?.();
      changeSpy.mockRestore();
      if (originalParentDescriptor) {
        Object.defineProperty(window, 'parent', originalParentDescriptor);
      } else {
        Object.defineProperty(window, 'parent', { configurable: true, value: window });
      }
      rootEl.remove();
      await i18n.changeLanguage('en');
    }
  });
});
