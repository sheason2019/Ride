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
  RideModuleContext,
  RideModuleSdk,
  SharedStateMap,
} from '@ride/sdk';
import type { SyncedUiModule } from '../state/hostTypes';
import { AgentDrawer } from '../../../../../../ride-std/ui/src/chat/AgentDrawer';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import { ModuleConfigView } from '../../../../../../ride-std/ui/src/config/ModuleConfigView';
import { SAMPLE_PROVIDERS_ENTRY } from './fixtures/configSchemas';
import { SandboxPoolManager } from '../microfrontends/SandboxPoolManager';
import type {
  AgentView,
  ClientSnapshot,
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
  navigateApp?: ReturnType<typeof vi.fn>;
  navigateModule?: ReturnType<typeof vi.fn>;
  goBack?: ReturnType<typeof vi.fn>;
  navState?: NavigationStateSnapshot;
  setTheme?: ReturnType<typeof vi.fn>;
  setLocale?: ReturnType<typeof vi.fn>;
}): RideModuleSdk {
  const ctx = guestContext();
  const navState = opts.navState ?? makeNavState();
  const state: SharedStateMap = { theme: 'light', locale: 'en' };
  return {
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
    state: {
      getSnapshot: () => ({ ...state }),
      get: <T = unknown>(key: string) => state[key] as T | undefined,
      load: vi.fn().mockResolvedValue(state),
      patch: vi.fn().mockImplementation(async (entries: Record<string, unknown>) => {
        if ('theme' in entries) await opts.setTheme?.(entries.theme);
        if ('locale' in entries) await opts.setLocale?.(entries.locale);
        return { ...state, ...entries };
      }),
      set: vi.fn().mockImplementation(async (key: string, value: unknown) => {
        if (key === 'theme') await opts.setTheme?.(value);
        if (key === 'locale') await opts.setLocale?.(value);
        return { ...state, [key]: value };
      }),
      subscribe: (cb) => {
        cb(state, Object.keys(state));
        return () => {};
      },
    },
    media: {
      resolveUrl: vi.fn(async (scope: string, p: string) => `asset://${encodeURIComponent(scope)}/${p}`),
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
    expect(navPanel).toHaveTextContent('Ride');
    expect(
      Array.from(navPanel.querySelectorAll('span')).some((el) => el.textContent?.trim() === 'R'),
    ).toBe(false);
    fireEvent.click(screen.getByTestId('drawer-preferences-btn'));
    fireEvent.click(await screen.findByTestId('drawer-pref-theme-dark'));
    fireEvent.click(screen.getByTestId('drawer-pref-locale-zh'));
    expect(setTheme).toHaveBeenCalledWith('dark');
    expect(setLocale).toHaveBeenCalledWith('zh');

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
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/styles/ui.css'),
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
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Models & Providers');
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:reload');

    fireEvent.click(screen.getByTestId('top-fab-back'));
    expect(goBack).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: /add provider/i }));
    await waitFor(() => {
      expect(screen.getByText('Untitled Provider')).toBeInTheDocument();
    });
    expect(screen.getByTestId('top-fab-action')).toHaveAttribute('data-action-id', 'config:save');

    // Empty provider name is blocked client-side before sending save_config RPC.
    fireEvent.click(screen.getByTestId('top-fab-action'));
    await waitFor(() => {
      expect(screen.getAllByText(/empty provider name/i).length).toBeGreaterThan(0);
    });
    expect(rpcCall).not.toHaveBeenCalledWith(
      expect.objectContaining({ request: expect.objectContaining({ op: 'save_config' }) }),
    );

    const keyInput = screen.getByPlaceholderText('e.g. openai, anthropic');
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

  it('SandboxPoolManager stamps routePath and moduleIdentity onto the guest context', () => {
    const manager = new SandboxPoolManager(2, {
      themeSnapshot: { mode: 'light' },
      locale: 'en',
      baseContext: guestContext(),
      platform: 'android',
    });
    const ctx = manager.buildSlotContext({
      mod: {
        id: 'ghcr.io/sheason2019/ride-std-chat',
        storage_key: 'ride-std-chat',
      } as unknown as SyncedUiModule,
      subPath: '/chat',
      routeParams: {},
    });
    expect(ctx.routePath).toBe('/chat');
    expect(ctx.moduleIdentity).toEqual({
      id: 'ghcr.io/sheason2019/ride-std-chat',
      storageKey: 'ride-std-chat',
    });
    manager.dispose();
  });
});
