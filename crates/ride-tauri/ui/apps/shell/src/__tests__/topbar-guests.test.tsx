import fs from 'node:fs';
import path from 'node:path';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
import { RideMotionProvider, ToastProvider } from '@ride/ui';
import type {
  NavigationStateSnapshot,
  PreferencesSnapshot,
  RideModuleContext,
  RideModuleSdk,
} from '@ride/sdk';
import type { SyncedUiModule } from '../state/hostTypes';
import { AgentDrawer } from '../../../../../../ride-std/ui/src/chat/AgentDrawer';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import { MachinesApp } from '../../../../../../ride-std/ui/src/dispatch/MachinesApp';
import { ModelsApp } from '../../../../../../ride-std/ui/src/models/ModelsApp';
import { SandboxPoolManager } from '../microfrontends/SandboxPoolManager';
import type {
  AgentView,
  ClientSnapshot,
  ConfigDocument,
} from '../../../../../../ride-std/ui/src/shared/types';

function guestContext(): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
  };
}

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
      {
        key: 'mod:ghcr.io/sheason2019/ride-std-provider:/models',
        appPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-provider/models',
        moduleId: 'ghcr.io/sheason2019/ride-std-provider',
        path: '/models',
        title: 'Models',
        placement: 'settings_tab',
        icon: 'settings',
        order: 10,
      },
    ],
    activeAppPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat/chat',
    activeNavKey: 'mod:ghcr.io/sheason2019/ride-std-chat:/chat',
    daemonLabel: 'This device',
    daemonReady: true,
    connectionReady: true,
    pendingBundleCount: 2,
  };
}

function makeGuestSdk(opts: {
  rpcCall?: RideModuleSdk['rpc']['call'];
  http?: RideModuleSdk['ext']['http'];
  navigateApp?: ReturnType<typeof vi.fn>;
  navigateModule?: ReturnType<typeof vi.fn>;
  goBack?: ReturnType<typeof vi.fn>;
  navState?: NavigationStateSnapshot;
  setTheme?: ReturnType<typeof vi.fn>;
  setLocale?: ReturnType<typeof vi.fn>;
}): RideModuleSdk {
  const ctx = guestContext();
  const navState = opts.navState ?? makeNavState();
  const prefs: PreferencesSnapshot = { theme: 'light', locale: 'en' };
  return {
    ext: {
      http:
        opts.http ??
        vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } }),
    },
    rpc: { call: opts.rpcCall ?? vi.fn().mockResolvedValue({}) },
    stream: { subscribe: () => () => {} },
    context: {
      get: vi.fn().mockResolvedValue(ctx),
      subscribe: (cb: (c: RideModuleContext) => void) => {
        cb(ctx);
        return () => {};
      },
    },
    theme: { getSnapshot: () => ({ mode: 'light' }), onChange: () => () => {} },
    navigation: {
      getSubPath: () => '/',
      pushSubPath: vi.fn(),
      navigateApp: opts.navigateApp ?? vi.fn().mockResolvedValue(undefined),
      navigateModule: opts.navigateModule ?? vi.fn().mockResolvedValue(undefined),
      goBack: opts.goBack ?? vi.fn().mockResolvedValue(undefined),
      getState: vi.fn().mockResolvedValue(navState),
      subscribeState: (cb) => {
        cb(navState);
        return () => {};
      },
    },
    preferences: {
      get: vi.fn().mockResolvedValue(prefs),
      setTheme: opts.setTheme ?? vi.fn().mockResolvedValue(undefined),
      setLocale: opts.setLocale ?? vi.fn().mockResolvedValue(undefined),
      subscribe: (cb) => {
        cb(prefs);
        return () => {};
      },
    },
    media: {
      streamInfo: vi.fn().mockResolvedValue(null),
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

describe('autonomous L2 top bars and navigation', () => {
  it('Chat renders its own L2TopBar, ChatNavDrawer, and AgentDrawer with layered z-index under scrims', async () => {
    await i18n.changeLanguage('en');
    const requests: Record<string, unknown>[] = [];
    const navigateApp = vi.fn().mockResolvedValue(undefined);
    const setTheme = vi.fn().mockResolvedValue(undefined);
    const setLocale = vi.fn().mockResolvedValue(undefined);
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      requests.push(request);
      if (request.op === 'snapshot') return chatSnapshot('agent-1');
      if (request.op === 'row_count') return 0;
      return null;
    });
    const sdk = makeGuestSdk({ rpcCall, navigateApp, setTheme, setLocale });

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
    expect(titleCapsule.tagName).toBe('SPAN');
    expect(titleCapsule.className.split(/\s+/)).toContain('pointer-events-auto');
    expect(titleCapsule.className.split(/\s+/)).toContain('select-text');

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
    expect(screen.getByTestId('nav-badge-daemon')).toHaveTextContent('2');

    // Open left ChatNavDrawer: nav-panel rises to z-50 above scrim (z-40),
    // while L2TopBar and closed AgentDrawer remain below at z-30.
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
    fireEvent.click(screen.getByTestId('drawer-preferences-btn'));
    fireEvent.click(await screen.findByTestId('drawer-pref-theme-dark'));
    fireEvent.click(screen.getByTestId('drawer-pref-locale-zh'));
    expect(setTheme).toHaveBeenCalledWith('dark');
    expect(setLocale).toHaveBeenCalledWith('zh');

    fireEvent.click(screen.getByTestId('nav-drawer-item-mod:ghcr.io/sheason2019/ride-std-provider:/models'));
    expect(navigateApp).toHaveBeenCalledWith('/m/ghcr.io%2Fsheason2019%2Fride-std-provider/models');

    // Open right AgentDrawer: agent-panel rises to z-50, nav-panel drops to z-30.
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
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/styles/ui.css'),
      'utf8',
    );
    expect(uiCss).toContain('--glass-scrim-content-blur');

    fireEvent.click(screen.getByTestId('agent-drawer-new'));
    await waitFor(() => {
      expect(requests).toContainEqual(expect.objectContaining({ op: 'unselect' }));
    });
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('New agent');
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
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/styles/ui.css'),
      'utf8',
    );
    expect(uiCss).toContain('div[role="presentation"][data-base-ui-inert]:has(+ .z-60)');
    expect(uiCss).toContain('z-index: 59');
  });

  it('Machines renders L2TopBar with Back FAB and SafeArea clearing chrome-top, with no drawer button', async () => {
    await i18n.changeLanguage('en');
    const goBack = vi.fn().mockResolvedValue(undefined);
    const http = vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } });
    const sdk = makeGuestSdk({ http, goBack });

    render(
      <RideMotionProvider>
        <ToastProvider>
          <MachinesApp sdk={sdk} />
        </ToastProvider>
      </RideMotionProvider>,
    );

    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Machines');
    expect(screen.queryByTestId('top-fab-drawer-trigger')).not.toBeInTheDocument();
    const backBtn = screen.getByTestId('top-fab-back');
    fireEvent.click(backBtn);
    expect(goBack).toHaveBeenCalledTimes(1);

    const machinesSafeArea = screen
      .getByTestId('machines-screen')
      .closest('[data-slot="safe-area"]') as HTMLElement | null;
    expect(machinesSafeArea?.getAttribute('style') ?? '').toContain('--ride-chrome-top');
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

  it('Models in main scope renders Back + Title + Add/Save TopFabs and handles clicks locally', async () => {
    await i18n.changeLanguage('en');
    const goBack = vi.fn().mockResolvedValue(undefined);
    const http = makeModelsHttp();
    const sdk = makeGuestSdk({ http, goBack });

    const { unmount } = render(
      <RideMotionProvider>
        <ToastProvider>
          <ModelsApp sdk={sdk} />
        </ToastProvider>
      </RideMotionProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId('settings-models-tab')).toBeInTheDocument();
    });
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Models');
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'models:add-provider');
    expect(screen.queryByTestId('add-provider-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('save-config-btn')).not.toBeInTheDocument();

    fireEvent.click(screen.getByTestId('top-fab-back'));
    expect(goBack).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(screen.getByText('Untitled provider')).toBeInTheDocument();
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'models:save');

    unmount();

    render(
      <RideMotionProvider>
        <ToastProvider>
          <ModelsApp sdk={sdk} />
        </ToastProvider>
      </RideMotionProvider>,
    );
    await waitFor(() => {
      expect(screen.getByDisplayValue('https://api.openai.com/v1')).toBeInTheDocument();
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'models:add-provider');

    fireEvent.change(screen.getByDisplayValue('https://api.openai.com/v1'), {
      target: { value: 'https://api2.openai.com/v1' },
    });
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'models:save');
    });

    fireEvent.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(http).toHaveBeenCalledWith(expect.objectContaining({ method: 'PUT', path: '/config' }));
    });
    await waitFor(() => {
      expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'models:add-provider');
    });
  });

  it('SandboxPoolManager stamps routePath and moduleIdentity onto the guest context', () => {
    const manager = new SandboxPoolManager(2, {
      themeSnapshot: { mode: 'light' },
      locale: 'en',
      baseContext: guestContext(),
      platform: 'android',
    });
    const ctx = manager.buildSlotContext({
      mod: {
        id: 'ghcr.io/sheason2019/ride-std-provider',
        storage_key: 'ride-std-provider',
      } as unknown as SyncedUiModule,
      subPath: '/models',
      routeParams: {},
    });
    expect(ctx.routePath).toBe('/models');
    expect(ctx.moduleIdentity).toEqual({
      id: 'ghcr.io/sheason2019/ride-std-provider',
      storageKey: 'ride-std-provider',
    });
    manager.dispose();
  });
});
