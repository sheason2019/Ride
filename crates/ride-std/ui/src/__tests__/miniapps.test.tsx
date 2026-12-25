import i18n from 'i18next';
import { initReactI18next } from 'react-i18next';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RideMotionProvider, ToastProvider, TooltipProvider } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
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
} {
  const navigateApp = vi.fn().mockResolvedValue(undefined);
  const goBack = vi.fn().mockResolvedValue(undefined);
  const sdk: RideModuleSdk = {
    theme: {
      getSnapshot: () => ({ mode: 'light' }),
      onChange: () => () => {},
    },
    navigation: {
      navigateApp,
      goBack,
      getState: () => ({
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
      }),
      subscribeState: () => () => {},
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
  return { sdk, navigateApp, goBack };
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

    const { sdk, navigateApp } = makeSdk();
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
    expect(fetchCount).toBe(1);

    await user.click(screen.getByTestId('miniapp-item-board'));
    await waitFor(() => {
      expect(navigateApp).toHaveBeenCalledWith(
        '/m/ghcr.io%2Fexample%2Fnotes/miniapp/board?view=all',
        { push: true },
      );
    });

    await user.click(screen.getByTestId('miniapps-refresh-btn'));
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

    const { sdk } = makeSdk({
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
    await user.click(screen.getByTestId('miniapps-refresh-btn'));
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
});
