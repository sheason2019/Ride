import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { act, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { NavigationStateSnapshot, RideModuleSdk } from '@ride/sdk';
import stdEn from '../i18n/en.json';
import stdZh from '../i18n/zh.json';
import { ChatApp } from '../chat/ChatApp';
import { installHttpApiMock, type MockStreamHandle } from './fixtures/httpMock';

if (!i18n.isInitialized) {
  void i18n.use(initReactI18next).init({
    resources: {
      en: { translation: stdEn },
      zh: { translation: stdZh },
    },
    lng: 'zh',
    fallbackLng: 'en',
    interpolation: { escapeValue: false },
  });
}

function makeSdk(overrides: Partial<RideModuleSdk['navigation']> = {}): {
  sdk: RideModuleSdk;
  navigateApp: ReturnType<typeof vi.fn>;
  goBack: ReturnType<typeof vi.fn>;
  emitNavState: (patch: Partial<NavigationStateSnapshot>) => void;
} {
  const navigateApp = vi.fn().mockResolvedValue(undefined);
  const goBack = vi.fn().mockResolvedValue(undefined);
  let navState: NavigationStateSnapshot = {
    entries: [
      {
        moduleId: 'ghcr.io/sheason2019/ride-std-chat',
        appPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat',
        label: 'Chat',
        hostRole: 'peer',
      },
    ],
    activeAppPath: '/m/ghcr.io%2Fsheason2019%2Fride-std-chat',
    activeModuleId: 'ghcr.io/sheason2019/ride-std-chat',
    centralLabel: 'Local',
    centralReady: true,
    connectionReady: true,
    pendingModuleCount: 0,
    modulesSignature: '1:ghcr.io/sheason2019/ride-std-chat@0.1.2:true',
  };
  const listeners = new Set<(state: NavigationStateSnapshot) => void>();
  const sdk: RideModuleSdk = {
    theme: {
      getSnapshot: () => ({ mode: 'light' }),
      onChange: () => () => {},
    },
    navigation: {
      navigateApp,
      goBack,
      getState: () => navState,
      subscribeState: (cb) => {
        listeners.add(cb);
        return () => {
          listeners.delete(cb);
        };
      },
      ...overrides,
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: () => () => {},
      getPlatform: () => 'linux',
      getLocale: () => 'zh',
    },
  };
  return {
    sdk,
    navigateApp,
    goBack,
    emitNavState: (patch) => {
      navState = { ...navState, ...patch };
      for (const cb of listeners) cb(navState);
    },
  };
}

let handle: MockStreamHandle | null = null;

afterEach(() => {
  handle?.restore();
  handle = null;
});

function renderChat(sdk: RideModuleSdk) {
  return render(
    <RideMotionProvider>
      <TooltipProvider>
        <ToastProvider>
          <ChatApp sdk={sdk} />
        </ToastProvider>
      </TooltipProvider>
    </RideMotionProvider>,
  );
}

describe('Chat MiniApps navigation & list view', () => {
  it('opens MiniApps from the nav drawer, loads gathered items, pushes native route on click, and returns to chat', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    let fetchCount = 0;

    handle = installHttpApiMock({
      autoHydrateSnapshot: true,
      onRpc: async (req, url) => {
        if (url === '/api/miniapps') {
          fetchCount += 1;
          return {
            miniapps: [
              {
                module_id: 'ghcr.io/example/notes',
                id: 'board',
                title: 'Notes Board',
                title_i18n: { zh: '笔记看板' },
                description: 'Project notes',
                description_i18n: { zh: '项目笔记视图' },
                path: '/miniapp/board?view=all',
                order: 10,
              },
            ],
          };
        }
        if (req.op === 'snapshot') {
          return {
            agents: [],
            models: [],
            commands: [],
            selected: null,
            live_state: {
              inbox: [],
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
            },
          };
        }
        return {};
      },
    });

    const { sdk, navigateApp, emitNavState } = makeSdk();
    renderChat(sdk);

    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await waitFor(() => {
      expect(screen.getByTestId('nav-drawer-miniapps')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('nav-drawer-miniapps'));

    await waitFor(() => {
      expect(screen.getByTestId('miniapps-screen')).toBeInTheDocument();
      expect(screen.getByTestId('miniapp-item-board')).toBeInTheDocument();
    });
    expect(screen.getByText('笔记看板')).toBeInTheDocument();
    expect(screen.getByText('项目笔记视图')).toBeInTheDocument();
    expect(screen.getByText('ghcr.io/example/notes')).toBeInTheDocument();
    expect(screen.getByText('/miniapp/board?view=all')).toBeInTheDocument();
    expect(screen.queryByTestId('miniapps-refresh-btn')).not.toBeInTheDocument();
    expect(fetchCount).toBe(1);

    await user.click(screen.getByTestId('miniapp-item-board'));
    await waitFor(() => {
      expect(navigateApp).toHaveBeenCalledWith(
        '/m/ghcr.io%2Fexample%2Fnotes/miniapp/board?view=all',
        { push: true, title: '笔记看板' },
      );
    });

    act(() => {
      emitNavState({ modulesSignature: '2:ghcr.io/example/notes@0.1.2:true' });
    });
    await waitFor(() => {
      expect(fetchCount).toBe(2);
    });

    await user.click(screen.getByTestId('top-fab-back'));
    await waitFor(() => {
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
    });
  });

  it('renders empty state when no MiniApps are registered and toasts on open failure', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let list: unknown[] = [];

    handle = installHttpApiMock({
      autoHydrateSnapshot: true,
      onRpc: async (req, url) => {
        if (url === '/api/miniapps') {
          return { miniapps: list };
        }
        if (req.op === 'snapshot') {
          return {
            agents: [],
            models: [],
            commands: [],
            selected: null,
            live_state: {
              inbox: [],
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
            },
          };
        }
        return {};
      },
    });

    const { sdk, emitNavState } = makeSdk({
      navigateApp: vi.fn().mockRejectedValue(new Error('module unavailable')),
    });
    renderChat(sdk);

    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await user.click(await screen.findByTestId('nav-drawer-miniapps'));

    await waitFor(() => {
      expect(screen.getByTestId('miniapps-empty')).toBeInTheDocument();
    });

    list = [
      {
        module_id: 'local/offline-app',
        id: 'offline',
        title: 'Offline App',
        path: '/',
        order: 0,
      },
    ];
    act(() => {
      emitNavState({ modulesSignature: '2:local/offline-app@0.1.2:true' });
    });
    const item = await screen.findByTestId('miniapp-item-offline');
    await user.click(item);

    await waitFor(() => {
      expect(screen.getByText(/module unavailable/)).toBeInTheDocument();
    });
  });

  it('surfaces error banner when /api/miniapps returns a malformed payload without miniapps array', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();

    handle = installHttpApiMock({
      autoHydrateSnapshot: true,
      onRpc: async (req, url) => {
        if (url === '/api/miniapps') {
          return {};
        }
        if (req.op === 'snapshot') {
          return {
            agents: [],
            models: [],
            commands: [],
            selected: null,
            live_state: {
              inbox: [],
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
            },
          };
        }
        return {};
      },
    });

    const { sdk } = makeSdk();
    renderChat(sdk);

    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await user.click(await screen.findByTestId('nav-drawer-miniapps'));

    await waitFor(() => {
      expect(screen.getByTestId('miniapps-error-banner')).toHaveTextContent(
        /missing `miniapps` array/,
      );
    });
    expect(screen.queryByTestId('miniapps-empty')).not.toBeInTheDocument();
  });

  it('syncs MiniApps and Module Settings sub-routes through sdk.navigation and unwinds cleanly', async () => {
    await i18n.changeLanguage('zh');
    const user = userEvent.setup();
    const stack: string[] = ['/'];
    const listeners = new Set<(subPath: string) => void>();
    const emit = () => {
      const cur = stack[stack.length - 1] ?? '/';
      for (const cb of listeners) cb(cur);
    };

    handle = installHttpApiMock({
      autoHydrateSnapshot: true,
      onRpc: async (req, url) => {
        if (url === '/api/miniapps') return { miniapps: [] };
        if (req.op === 'snapshot') {
          return {
            agents: [],
            models: [],
            commands: [],
            selected: null,
            live_state: {
              inbox: [],
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
            },
          };
        }
        return {};
      },
    });

    const { sdk } = makeSdk({
      getSubPath: () => stack[stack.length - 1] ?? '/',
      navigateSubPath: (subPath, options) => {
        if (options?.replace) {
          stack[stack.length - 1] = subPath;
        } else if (stack[stack.length - 1] !== subPath) {
          stack.push(subPath);
        }
        emit();
      },
      subscribeSubPath: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
      goBack: vi.fn().mockImplementation(async () => {
        if (stack.length > 1) {
          stack.pop();
          emit();
        }
      }),
    });
    renderChat(sdk);

    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await user.click(await screen.findByTestId('nav-drawer-miniapps'));
    await waitFor(() => {
      expect(screen.getByTestId('miniapps-screen')).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/miniapps');
    });

    await user.click(screen.getByTestId('top-fab-back'));
    await waitFor(() => {
      expect(screen.queryByTestId('miniapps-screen')).not.toBeInTheDocument();
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/');
    });

    await user.click(screen.getByTestId('top-fab-drawer-trigger'));
    await user.click(await screen.findByTestId('nav-drawer-module-config'));
    await waitFor(() => {
      expect(screen.getByTestId('module-config-screen')).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/settings');
    });

    await user.click(screen.getByTestId('top-fab-back'));
    await waitFor(() => {
      expect(screen.queryByTestId('module-config-screen')).not.toBeInTheDocument();
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/');
    });
  });

  it('toasts and rewinds to / when cold-booting /agents/missing-id fails select', async () => {
    await i18n.changeLanguage('en');
    const stack: string[] = ['/agents/missing-id'];
    const listeners = new Set<(subPath: string) => void>();
    const emit = () => {
      const cur = stack[stack.length - 1] ?? '/';
      for (const cb of listeners) cb(cur);
    };

    handle = installHttpApiMock({
      autoHydrateSnapshot: true,
      onRpc: async (req) => {
        if (req.op === 'select') {
          throw new Error('agent not found');
        }
        if (req.op === 'snapshot') {
          return {
            agents: [],
            models: [],
            commands: [],
            selected: null,
            live_state: {
              inbox: [],
              busy: false,
              state_label: null,
              started: false,
              row_count: 0,
            },
          };
        }
        return {};
      },
    });

    const { sdk } = makeSdk({
      getSubPath: () => stack[stack.length - 1] ?? '/',
      canGoBackSubPath: () => stack.length > 1,
      navigateSubPath: (subPath, options) => {
        if (options?.replace) {
          stack[stack.length - 1] = subPath;
        } else if (stack[stack.length - 1] !== subPath) {
          stack.push(subPath);
        }
        emit();
      },
      subscribeSubPath: (cb) => {
        listeners.add(cb);
        return () => listeners.delete(cb);
      },
    });
    renderChat(sdk);

    await waitFor(() => {
      expect(screen.getByText(/agent not found/)).toBeInTheDocument();
      expect(sdk.navigation.getSubPath?.()).toBe('/');
    });
  });
});
