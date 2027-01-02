import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { DRILL_SLIDE_VARIANTS } from '@ride/ui';
import '../i18n';
import i18n from '../i18n';
import { App } from '../App';
import type { HostBridge } from '../state/hostBridge';
import type { HostEventFrame, ModuleView, SyncedUiModule } from '../state/hostTypes';
import { attachModuleFrameGuest } from './fixtures/moduleFrameHarness';

const CHAT_MOD: SyncedUiModule = {
  id: 'ride-std-chat',
  storage_key: 'ride-std-chat',
  version: '0.1.2-dev.5',
  ui_sha256: 'sha-chat',
  origin_url: 'http://ride-std-chat.localhost:41000',
  host_role: 'peer',
  title: 'Ride Standard AI Suite',
  title_i18n: { zh: 'Ride 标准 AI 套件', en: 'Ride Standard AI Suite' },
};

const NOVEL_MOD: SyncedUiModule = {
  id: 'ride-std-ext-novel',
  storage_key: 'ride-std-ext-novel',
  version: '0.1.2-dev.5',
  ui_sha256: 'sha-novel',
  origin_url: 'http://ride-std-ext-novel.localhost:41000',
  host_role: 'peer',
};

const CHAT_VIEW: ModuleView = {
  id: 'ride-std-chat',
  storage_key: 'ride-std-chat',
  version: '0.1.2-dev.5',
  enabled: true,
  essential: true,
  order: 0,
  source: { kind: 'binary' },
  installed_at: '2026-12-27T00:00:00Z',
  last_error: null,
};

const NOVEL_VIEW: ModuleView = {
  id: 'ride-std-ext-novel',
  storage_key: 'ride-std-ext-novel',
  version: '0.1.2-dev.5',
  enabled: true,
  essential: false,
  order: 1,
  source: { kind: 'binary' },
  installed_at: '2026-12-27T00:00:00Z',
  last_error: null,
};

function makeBridge(overrides: Partial<HostBridge> = {}) {
  let emitFrame: ((frame: HostEventFrame) => void) | null = null;
  const bridge: HostBridge = {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'zh' }),
    statePatch: vi.fn().mockImplementation(async (patch) => ({
      theme: 'light',
      locale: 'zh',
      ...patch,
    })),
    centralsLoad: vi.fn().mockResolvedValue({
      centrals: [
        { url: 'http://192.168.1.10:17433', token: '', last_used: '2026-12-27' },
      ],
      current: '',
      token: '',
    }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 2, ui_module_count: 1 },
      ui_modules: [CHAT_MOD],
      modules: [CHAT_VIEW, NOVEL_VIEW],
    }),
    centralSwitch: vi.fn().mockImplementation(async (url: string) => ({
      ready: true,
      connection_ready: true,
      ui_module_count: 1,
      url: url || 'http://127.0.0.1:17433',
      module_sync: { phase: 'ready', module_count: 1, ui_module_count: 1 },
    })),
    centralForget: vi.fn().mockResolvedValue([]),
    moduleInstallUrl: vi.fn().mockResolvedValue({ id: 'x', version: '0.1.0', enabled: true }),
    moduleInstallBytes: vi.fn().mockResolvedValue({ id: 'x', version: '0.1.0', enabled: true }),
    moduleSetEnabled: vi.fn().mockResolvedValue({ id: 'x', version: '0.1.0', enabled: true }),
    modulesList: vi.fn().mockResolvedValue([CHAT_VIEW, NOVEL_VIEW]),
    uiModulesList: vi.fn().mockResolvedValue([CHAT_MOD]),
    moduleWebTarget: vi.fn(async (id: string) =>
      id === NOVEL_MOD.id ? { ...NOVEL_MOD } : null,
    ),
    syncModules: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 2, ui_module_count: 1 }),
    subscribeHostEvents: vi.fn(async (cb) => {
      emitFrame = cb;
    }),
    pickModuleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
  return {
    bridge,
    emit: (frame: HostEventFrame) => emitFrame?.(frame),
  };
}

describe('WinUI single-window titlebar tabs on desktop', () => {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: {
      invoke: unknown;
      transformCallback?: unknown;
      unregisterCallback?: unknown;
    };
    __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener: unknown };
  };
  let prevTauri: typeof win.__TAURI_INTERNALS__;
  let prevEventInternals: typeof win.__TAURI_EVENT_PLUGIN_INTERNALS__;
  let origUa: PropertyDescriptor | undefined;

  beforeEach(async () => {
    await i18n.changeLanguage('zh');
    sessionStorage.clear();
    window.location.hash = '';
    prevTauri = win.__TAURI_INTERNALS__;
    prevEventInternals = win.__TAURI_EVENT_PLUGIN_INTERNALS__;
    origUa = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');
    win.__TAURI_INTERNALS__ = {
      invoke: vi.fn().mockResolvedValue(false),
      transformCallback: vi.fn(() => 1),
      unregisterCallback: vi.fn(),
    };
    win.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: vi.fn() };
    Object.defineProperty(Navigator.prototype, 'userAgent', {
      configurable: true,
      get: () => 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)',
    });
  });

  afterEach(() => {
    sessionStorage.clear();
    document.title = '';
    if (prevTauri === undefined) delete win.__TAURI_INTERNALS__;
    else win.__TAURI_INTERNALS__ = prevTauri;
    if (prevEventInternals === undefined) delete win.__TAURI_EVENT_PLUGIN_INTERNALS__;
    else win.__TAURI_EVENT_PLUGIN_INTERNALS__ = prevEventInternals;
    if (origUa) Object.defineProperty(Navigator.prototype, 'userAgent', origUa);
  });

  it('creates sibling titlebar tabs and keeps iframes alive (0ms switch) across Console, Chat, and Novel', async () => {
    const user = userEvent.setup();
    const { bridge } = makeBridge();
    const { container } = render(<App bridge={bridge} />);

    // Pinned Console tab inside DesktopTitlebar with a single drag region.
    const titlebar = await screen.findByTestId('desktop-titlebar');
    expect(titlebar.className).toContain('h-10');
    expect(titlebar).toContainElement(screen.getByTestId('desktop-tab-central'));
    expect(titlebar).toContainElement(screen.getByTestId('desktop-window-controls'));
    expect(titlebar).toContainElement(screen.getByTestId('winui-titlebar-backdrop'));
    expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
    const tabStrip = screen.getByTestId('desktop-tab-strip');
    expect(tabStrip.className).toContain('items-end');
    expect(tabStrip.className).toContain('pt-2');
    const centralTabBtn = screen.getByTestId('desktop-tab-central');
    expect(centralTabBtn).toHaveAttribute('aria-selected', 'true');
    expect(centralTabBtn).toHaveTextContent('控制台');
    expect(centralTabBtn.parentElement).toHaveAttribute('data-winui-tab-active', 'true');
    expect(centralTabBtn.parentElement?.className).toContain('max-w-[240px]');
    expect(centralTabBtn.parentElement?.className).toContain('h-8');
    expect(centralTabBtn.querySelector('.bg-primary.h-\\[2px\\]')).toBeNull();
    expect(screen.queryByTestId('desktop-tab-add')).not.toBeInTheDocument();

    // Open Chat entry from Central detail.
    await user.click(await screen.findByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));

    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-chat',
    )) as HTMLIFrameElement;
    expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveTextContent('Ride 标准 AI 套件');
    expect(document.title).toBe('Ride 标准 AI 套件 — Ride');

    // Open MiniApp Novel from Chat -> sibling tab (no OS window spawned).
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-novel', {
        push: true,
        title: '动态小说',
      });
    });

    const novelIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-ext-novel',
    )) as HTMLIFrameElement;
    expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toHaveAttribute(
      'aria-selected',
      'true',
    );
    expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toHaveTextContent('动态小说');
    const novelTabIcon = screen
      .getByTestId('desktop-tab-ride-std-ext-novel')
      .querySelector('svg');
    expect(novelTabIcon).toHaveAttribute('width', '16');
    expect(novelTabIcon).toHaveAttribute('height', '16');
    const novelCloseIcon = screen
      .getByTestId('desktop-tab-close-ride-std-ext-novel')
      .querySelector('svg');
    expect(novelCloseIcon).toHaveAttribute('width', '9');
    expect(novelCloseIcon).toHaveAttribute('height', '9');
    expect(document.title).toBe('动态小说 — Ride');

    // Guest pushes sub-path inside Novel -> Shell URL reflects it without reloading iframe.
    const { sdk: novelSdk } = attachModuleFrameGuest(novelIframe);
    act(() => {
      novelSdk.navigation.navigateSubPath?.('/novels/demo');
    });
    await waitFor(() => {
      expect(window.location.hash).toBe('#/m/ride-std-ext-novel/novels/demo');
    });
    expect(screen.getByTestId('module-frame-iframe-ride-std-ext-novel')).toBe(novelIframe);

    // Switch Novel -> Console -> Chat -> Novel: exact same iframe DOM nodes stay mounted and sub-path is preserved.
    await user.click(screen.getByTestId('desktop-tab-central'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    });
    expect(document.title).toBe('Ride');
    expect(screen.getByTestId('module-frame-iframe-ride-std-chat')).toBe(chatIframe);
    expect(screen.getByTestId('module-frame-iframe-ride-std-ext-novel')).toBe(novelIframe);
    expect(screen.getByTestId('tier-layer-workspace')).toHaveAttribute('aria-hidden', 'true');

    await user.click(screen.getByTestId('desktop-tab-ride-std-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });
    expect(screen.getByTestId('module-frame-iframe-ride-std-chat')).toBe(chatIframe);

    await user.click(screen.getByTestId('desktop-tab-ride-std-ext-novel'));
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toHaveAttribute(
        'aria-selected',
        'true',
      );
      expect(window.location.hash).toBe('#/m/ride-std-ext-novel/novels/demo');
    });
    expect(screen.getByTestId('module-frame-iframe-ride-std-ext-novel')).toBe(novelIframe);
    expect(novelSdk.navigation.getSubPath?.()).toBe('/novels/demo');

    novelSdk.dispose?.();
    chatSdk.dispose?.();
  });

  it('closes tabs via button, middle-click, Ctrl+W, and goBack while returning focus to opener', async () => {
    const user = userEvent.setup();
    const { bridge } = makeBridge();
    render(<App bridge={bridge} />);

    // Open Chat -> Novel.
    await user.click(await screen.findByTestId('central-item-__local__'));
    await user.click(await screen.findByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-chat',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-novel', {
        push: true,
        title: '动态小说',
      });
    });
    await screen.findByTestId('module-frame-iframe-ride-std-ext-novel');

    // Close via X button -> returns focus to opener (Chat).
    await user.click(screen.getByTestId('desktop-tab-close-ride-std-ext-novel'));
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-ext-novel')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });
    expect(screen.getByTestId('module-frame-iframe-ride-std-chat')).toBe(chatIframe);

    // Re-open Novel and close inactive background tab while on Console -> stays on Console.
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-novel', {
        push: true,
        title: '动态小说',
      });
    });
    await screen.findByTestId('desktop-tab-ride-std-ext-novel');
    await user.click(screen.getByTestId('desktop-tab-central'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });
    fireEvent(
      screen.getByTestId('desktop-tab-ride-std-ext-novel').parentElement!,
      new MouseEvent('auxclick', { button: 1, bubbles: true, cancelable: true }),
    );
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-ext-novel')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();

    // Ctrl+W on Console is a safe no-op.
    fireEvent.keyDown(window, { key: 'w', ctrlKey: true });
    expect(screen.getByTestId('desktop-tab-central')).toBeInTheDocument();
    expect(screen.getByTestId('desktop-tab-ride-std-chat')).toBeInTheDocument();

    // Re-open Novel, close via Ctrl+W -> back to Chat; close Chat via goBack -> back to Console.
    await user.click(screen.getByTestId('desktop-tab-ride-std-chat'));
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-novel', {
        push: true,
        title: '动态小说',
      });
    });
    await screen.findByTestId('module-frame-iframe-ride-std-ext-novel');
    fireEvent.keyDown(window, { key: 'w', ctrlKey: true });
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-ext-novel')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });

    await act(async () => {
      await chatSdk.navigation.goBack();
    });
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-chat')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    chatSdk.dispose?.();
  });

  it('supports Ctrl+Tab/Shift+Tab, Ctrl+1/2, Ctrl+comma, auto-closes disabled modules, and clears tabs on Central switch', async () => {
    const user = userEvent.setup();
    const { bridge, emit } = makeBridge();
    render(<App bridge={bridge} />);

    await user.click(await screen.findByTestId('central-item-__local__'));
    await user.click(await screen.findByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-chat',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-novel', {
        push: true,
        title: '动态小说',
      });
    });
    await screen.findByTestId('desktop-tab-ride-std-ext-novel');

    // Ctrl+Tab cycles Novel -> Console; Ctrl+Shift+Tab cycles Console -> Novel.
    fireEvent.keyDown(window, { key: 'Tab', ctrlKey: true });
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    });
    fireEvent.keyDown(window, { key: 'Tab', ctrlKey: true, shiftKey: true });
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });

    // Ctrl+2 jumps to Chat; Ctrl+, jumps to /central/detail while keeping tabs open; Ctrl+1 returns to Console.
    fireEvent.keyDown(window, { key: '2', ctrlKey: true });
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });
    fireEvent.keyDown(window, { key: ',', ctrlKey: true });
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toBeInTheDocument();
    });
    fireEvent.keyDown(window, { key: '2', ctrlKey: true });
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });
    fireEvent.keyDown(window, { key: '1', ctrlKey: true });
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    });

    // Disabling an open module automatically closes its tab.
    vi.mocked(bridge.moduleWebTarget!).mockResolvedValueOnce(null);
    act(() => {
      emit({
        type: 'modules_updated',
        data: {
          generation: 2,
          reason: 'hot_reload',
          changed_modules: ['ride-std-ext-novel'],
          ui_modules: [CHAT_MOD],
        },
      });
    });
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-ext-novel')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('desktop-tab-ride-std-chat')).toBeInTheDocument();

    // Switching Central clears tabs from the previous Central.
    await user.click(screen.getByTestId('central-back-btn'));
    await user.click(await screen.findByTestId('central-item-http://192.168.1.10:17433'));
    await waitFor(() => {
      expect(bridge.centralSwitch).toHaveBeenCalledWith('http://192.168.1.10:17433', null);
      expect(screen.queryByTestId('desktop-tab-ride-std-chat')).not.toBeInTheDocument();
    });

    chatSdk.dispose?.();
  });

  it('opens tab context menu on right-click and executes reload, close right, close others, and console close others', async () => {
    const user = userEvent.setup();
    const COUNTER_MOD: SyncedUiModule = {
      id: 'ride-std-ext-counter',
      storage_key: 'ride-std-ext-counter',
      version: '0.1.2-dev.5',
      ui_sha256: 'sha-counter',
      origin_url: 'http://ride-std-ext-counter.localhost:41000',
      host_role: 'peer',
      title: '计数器',
    };
    const COUNTER_VIEW: ModuleView = {
      id: 'ride-std-ext-counter',
      storage_key: 'ride-std-ext-counter',
      version: '0.1.2-dev.5',
      enabled: true,
      essential: false,
      order: 2,
      source: { kind: 'binary' },
      installed_at: '2026-12-27T00:00:00Z',
      last_error: null,
    };
    const { bridge } = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 3, ui_module_count: 1 },
        ui_modules: [CHAT_MOD],
        modules: [CHAT_VIEW, NOVEL_VIEW, COUNTER_VIEW],
      }),
      moduleWebTarget: vi.fn(async (id: string) => {
        if (id === 'ride-std-ext-novel') return NOVEL_MOD;
        if (id === 'ride-std-ext-counter') return COUNTER_MOD;
        return null;
      }),
    });
    render(<App bridge={bridge} />);

    // Right-clicking empty titlebar chrome suppresses the raw browser menu.
    const titlebar = await screen.findByTestId('desktop-titlebar');
    expect(fireEvent.contextMenu(titlebar)).toBe(false);

    // Open Chat -> Novel -> Counter.
    await user.click(await screen.findByTestId('central-item-__local__'));
    await user.click(await screen.findByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-chat',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-novel', {
        push: true,
        title: '动态小说',
      });
    });
    const novelIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-ext-novel',
    )) as HTMLIFrameElement;
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/ride-std-ext-counter', {
        push: true,
        title: '计数器',
      });
    });
    await screen.findByTestId('module-frame-iframe-ride-std-ext-counter');

    // Rightmost tab (Counter) has "close right" disabled.
    fireEvent.contextMenu(screen.getByTestId('desktop-tab-ride-std-ext-counter'), {
      clientX: 480,
      clientY: 24,
    });
    const counterMenu = await screen.findByTestId('desktop-tab-ctx-menu-ride-std-ext-counter');
    expect(counterMenu).toBeInTheDocument();
    expect(
      screen.getByTestId('desktop-tab-ctx-close-right-ride-std-ext-counter'),
    ).toHaveAttribute('aria-disabled', 'true');
    // Reloading Counter remounts only Counter's iframe while keeping Novel's alive.
    const counterIframeBefore = screen.getByTestId('module-frame-iframe-ride-std-ext-counter');
    await user.click(screen.getByTestId('desktop-tab-ctx-reload-ride-std-ext-counter'));
    await waitFor(() => {
      expect(screen.getByTestId('module-frame-iframe-ride-std-ext-counter')).not.toBe(
        counterIframeBefore,
      );
    });
    expect(screen.getByTestId('module-frame-iframe-ride-std-ext-novel')).toBe(novelIframe);

    // Close tabs to the right from Novel -> closes Counter and focuses Novel.
    fireEvent.contextMenu(screen.getByTestId('desktop-tab-ride-std-ext-novel'), {
      clientX: 300,
      clientY: 24,
    });
    const closeRightNovel = await screen.findByTestId(
      'desktop-tab-ctx-close-right-ride-std-ext-novel',
    );
    expect(closeRightNovel).not.toHaveAttribute('aria-disabled', 'true');
    await user.click(closeRightNovel);
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-ext-counter')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });

    // Close other tabs from Novel -> closes Chat, keeps Novel.
    fireEvent.contextMenu(screen.getByTestId('desktop-tab-ride-std-ext-novel'), {
      clientX: 300,
      clientY: 24,
    });
    await user.click(
      await screen.findByTestId('desktop-tab-ctx-close-others-ride-std-ext-novel'),
    );
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-chat')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-ext-novel')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });

    // Right-clicking Console -> "close other tabs" closes Novel and returns to Console.
    fireEvent.contextMenu(screen.getByTestId('desktop-tab-central'), {
      clientX: 80,
      clientY: 24,
    });
    await user.click(await screen.findByTestId('desktop-tab-ctx-central-close-others'));
    await waitFor(() => {
      expect(screen.queryByTestId('desktop-tab-ride-std-ext-novel')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
    });

    chatSdk.dispose?.();
  });

  it('does not leave a zombie raw-URL tab when closing a slash-ID MiniApp tab repeatedly', async () => {
    const user = userEvent.setup();
    const SLASH_NOVEL_MOD: SyncedUiModule = {
      id: 'ghcr.io/sheason2019/ride-std-ext-novel',
      storage_key: 'ghcr.io_sheason2019_ride-std-ext-novel',
      version: '0.1.2-dev.5',
      ui_sha256: 'sha-slash-novel',
      origin_url: 'http://ghcr-novel.localhost:41000',
      host_role: 'peer',
    };
    const SLASH_NOVEL_VIEW: ModuleView = {
      id: SLASH_NOVEL_MOD.id,
      storage_key: SLASH_NOVEL_MOD.storage_key,
      version: '0.1.2-dev.5',
      enabled: true,
      essential: false,
      order: 1,
      source: { kind: 'binary' },
      installed_at: '2026-12-27T00:00:00Z',
      last_error: null,
    };
    const { bridge } = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 1,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 2, ui_module_count: 1 },
        ui_modules: [CHAT_MOD],
        modules: [CHAT_VIEW, SLASH_NOVEL_VIEW],
      }),
      moduleWebTarget: vi.fn(async (id: string) =>
        id === SLASH_NOVEL_MOD.id ? { ...SLASH_NOVEL_MOD } : null,
      ),
    });
    render(<App bridge={bridge} />);

    await user.click(await screen.findByTestId('central-item-__local__'));
    await user.click(await screen.findByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));
    const chatIframe = (await screen.findByTestId(
      'module-frame-iframe-ride-std-chat',
    )) as HTMLIFrameElement;
    const { sdk: chatSdk } = attachModuleFrameGuest(chatIframe);

    const openNovel = async () => {
      await act(async () => {
        await chatSdk.navigation.navigateApp(
          `/m/${encodeURIComponent(SLASH_NOVEL_MOD.id)}`,
          { push: true, title: '动态小说' },
        );
      });
      await screen.findByTestId(`desktop-tab-${SLASH_NOVEL_MOD.storage_key}`);
    };

    // Open -> close via X button.
    await openNovel();
    expect(screen.getByTestId(`desktop-tab-${SLASH_NOVEL_MOD.storage_key}`)).toHaveTextContent(
      '动态小说',
    );
    await user.click(screen.getByTestId(`desktop-tab-close-${SLASH_NOVEL_MOD.storage_key}`));
    await waitFor(() => {
      expect(screen.queryByTestId(`desktop-tab-${SLASH_NOVEL_MOD.storage_key}`)).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });
    expect(screen.queryByText(SLASH_NOVEL_MOD.id)).not.toBeInTheDocument();

    // Re-open -> close via goBack() (no zombie raw-URL tab).
    await openNovel();
    const novelIframe = (await screen.findByTestId(
      `module-frame-iframe-${SLASH_NOVEL_MOD.storage_key}`,
    )) as HTMLIFrameElement;
    const { sdk: novelSdk } = attachModuleFrameGuest(novelIframe);
    await act(async () => {
      await novelSdk.navigation.goBack();
    });
    await waitFor(() => {
      expect(screen.queryByTestId(`desktop-tab-${SLASH_NOVEL_MOD.storage_key}`)).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });
    expect(screen.queryByText(SLASH_NOVEL_MOD.id)).not.toBeInTheDocument();

    novelSdk.dispose?.();
    chatSdk.dispose?.();
  });

  it('keeps desktop tab bar visible and collapses traffic-light left inset in macOS fullscreen', async () => {
    const user = userEvent.setup();
    const callbacks = new Map<number, (ev: { payload: unknown }) => void>();
    let nextCbId = 1;
    const windowStateHandlerIds = new Set<number>();

    Object.defineProperty(Navigator.prototype, 'userAgent', {
      configurable: true,
      get: () => 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)',
    });
    const invokeSpy = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
      if (cmd === 'plugin:event|listen') {
        if (args?.event === 'ride://window-state' && typeof args.handler === 'number') {
          windowStateHandlerIds.add(args.handler);
        }
        return args?.handler ?? 1;
      }
      return false;
    });
    win.__TAURI_INTERNALS__ = {
      transformCallback: vi.fn((cb: (ev: { payload: unknown }) => void) => {
        const id = nextCbId++;
        callbacks.set(id, cb);
        return id;
      }),
      unregisterCallback: vi.fn((id: number) => {
        callbacks.delete(id);
        windowStateHandlerIds.delete(id);
      }),
      invoke: invokeSpy,
    };

    const { bridge } = makeBridge();
    render(<App bridge={bridge} />);

    const spacer = await screen.findByTestId('macos-traffic-light-spacer');
    expect(spacer).toHaveClass('pl-[80px]');
    expect(spacer).toHaveClass('transition-[padding-left]');
    expect(spacer).toHaveClass('duration-[280ms]');
    expect(spacer).toHaveClass('ease-[var(--ease-drawer)]');
    expect(spacer).toHaveClass('motion-reduce:transition-none');
    expect(spacer).toHaveAttribute('data-tauri-drag-region');
    expect(spacer).toContainElement(screen.getByTestId('desktop-tab-central'));

    await user.click(await screen.findByTestId('central-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('central-enter-server-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('central-enter-server-btn'));
    await user.click(await screen.findByTestId('central-entry-ride-std-chat'));

    await screen.findByTestId('module-frame-iframe-ride-std-chat');
    expect(spacer).toContainElement(screen.getByTestId('desktop-tab-ride-std-chat'));
    expect(screen.getByTestId('tier-layer-workspace')).toHaveStyle({ top: '40px' });

    const chatTabWrapper = screen
      .getByTestId('desktop-tab-ride-std-chat')
      .closest('[data-winui-tab-active="true"]') as HTMLElement;
    expect(chatTabWrapper).not.toBeNull();
    let simulatedLeft = 88;
    const spacerRectSpy = vi.spyOn(spacer, 'getBoundingClientRect').mockImplementation(
      () => new DOMRect(0, 0, 1200, 40),
    );
    const tabRectSpy = vi.spyOn(chatTabWrapper, 'getBoundingClientRect').mockImplementation(
      () => new DOMRect(simulatedLeft, 8, 200, 32),
    );

    const emitWindowState = (payload: { fullscreen: boolean; maximized: boolean }) => {
      for (const id of windowStateHandlerIds) {
        callbacks.get(id)?.({ payload });
      }
    };

    await waitFor(() => {
      expect(windowStateHandlerIds.size).toBeGreaterThan(0);
    });

    // Enter macOS native fullscreen: tab bar stays mounted, left inset collapses, drag region disabled.
    simulatedLeft = 8;
    act(() => {
      emitWindowState({ fullscreen: true, maximized: false });
    });

    await waitFor(() => {
      expect(screen.getByTestId('macos-traffic-light-spacer')).toHaveClass('pl-0');
      expect(screen.getByTestId('winui-titlebar-contour').getAttribute('d')).toContain('H 4.5');
    });
    const fsSpacer = screen.getByTestId('macos-traffic-light-spacer');
    expect(fsSpacer).not.toHaveClass('pl-[80px]');
    expect(fsSpacer).not.toHaveAttribute('data-tauri-drag-region');
    expect(fsSpacer).toContainElement(screen.getByTestId('desktop-tab-central'));
    expect(fsSpacer).toContainElement(screen.getByTestId('desktop-tab-ride-std-chat'));
    expect(screen.getByTestId('tier-layer-workspace')).toHaveStyle({ top: '40px' });
    expect(invokeSpy).not.toHaveBeenCalledWith(
      'window_action',
      { action: 'reveal_traffic_lights' },
      undefined,
    );

    // Switching tabs still works in fullscreen.
    await user.click(screen.getByTestId('desktop-tab-central'));
    await waitFor(() => {
      expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    });
    await user.click(screen.getByTestId('desktop-tab-ride-std-chat'));
    await waitFor(() => {
      expect(screen.getByTestId('desktop-tab-ride-std-chat')).toHaveAttribute(
        'aria-selected',
        'true',
      );
    });

    // Exit fullscreen: left traffic-light inset, drag region, and SVG contour are restored;
    // traffic lights wait until the padding-left transition finishes before fading in.
    simulatedLeft = 88;
    act(() => {
      emitWindowState({ fullscreen: false, maximized: false });
    });

    await waitFor(() => {
      expect(screen.getByTestId('macos-traffic-light-spacer')).toHaveClass('pl-[80px]');
      expect(screen.getByTestId('winui-titlebar-contour').getAttribute('d')).toContain('H 84.5');
    });
    expect(invokeSpy).not.toHaveBeenCalledWith(
      'window_action',
      { action: 'reveal_traffic_lights' },
      undefined,
    );

    const transitionEnd = new Event('transitionend', { bubbles: true });
    Object.defineProperty(transitionEnd, 'propertyName', { value: 'padding-left' });
    fireEvent(screen.getByTestId('macos-traffic-light-spacer'), transitionEnd);

    await waitFor(() => {
      expect(invokeSpy).toHaveBeenCalledWith(
        'window_action',
        { action: 'reveal_traffic_lights' },
        undefined,
      );
    });
    expect(screen.getByTestId('macos-traffic-light-spacer')).toHaveAttribute(
      'data-tauri-drag-region',
    );
    spacerRectSpy.mockRestore();
    tabRectSpy.mockRestore();
  });

  it('returns to /central/detail and keeps the Console tab selected after removing a module from its detail view', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    let currentModules: ModuleView[] = [
      {
        id: 'ghcr.io/sheason2019/ride-std-chat',
        storage_key: 'ride-std-chat',
        version: '0.1.2-rc.2',
        enabled: true,
        explicit: true,
        required_permissions: [],
        essential: false,
        order: 10,
        source: {
          kind: 'oci',
          reference: 'ghcr.io/sheason2019/ride-std-chat:0.1.2-rc.2',
          digest: 'sha256:' + 'a'.repeat(64),
          config_digest: 'sha256:' + 'b'.repeat(64),
        },
        installed_at: '2026-12-29T00:00:00Z',
        last_error: null,
      },
    ];
    let resolveInitialModules!: (mods: ModuleView[]) => void;
    const initialModulesPromise = new Promise<ModuleView[]>((resolve) => {
      resolveInitialModules = resolve;
    });
    let initialLoad = true;
    const modulesList = vi.fn().mockImplementation(async () => {
      if (initialLoad) {
        initialLoad = false;
        return initialModulesPromise;
      }
      return currentModules;
    });
    const moduleRemove = vi.fn().mockImplementation(async (id: string) => {
      currentModules = currentModules.filter((m) => m.id !== id);
      return { removed: id };
    });
    const { bridge } = makeBridge({
      bootStatus: vi.fn().mockResolvedValue({
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: 'http://127.0.0.1:17433',
        module_sync: { phase: 'ready', module_count: 1, ui_module_count: 0 },
        ui_modules: [],
      }),
      modulesList,
      uiModulesList: vi.fn().mockResolvedValue([]),
      moduleRemove,
    });

    window.location.hash = '#/central/modules/ghcr.io%2Fsheason2019%2Fride-std-chat';
    render(<App bridge={bridge} />);

    // Before modulesList resolves (modulesLoaded === false), keep the target URL and Console tab selected.
    await waitFor(() => {
      expect(modulesList).toHaveBeenCalledTimes(1);
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    });
    expect(window.location.hash).toBe('#/central/modules/ghcr.io%2Fsheason2019%2Fride-std-chat');
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();

    await act(async () => {
      resolveInitialModules(currentModules);
    });

    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view')).toBeInTheDocument();
      expect(screen.queryByTestId('central-detail-view')).not.toBeInTheDocument();
      expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
    });

    await waitFor(() => {
      expect(screen.getByTestId('module-detail-view').style.opacity).toBe('1');
    });

    const drillInitialSpy = vi.spyOn(DRILL_SLIDE_VARIANTS, 'initial');
    const drillExitSpy = vi.spyOn(DRILL_SLIDE_VARIANTS, 'exit');
    try {
      await user.click(screen.getByTestId('module-detail-remove-btn'));
      await user.click(await screen.findByTestId('module-remove-confirm-btn'));

      await waitFor(() => {
        expect(moduleRemove).toHaveBeenCalledWith('ghcr.io/sheason2019/ride-std-chat', false);
        expect(screen.getByTestId('central-detail-view')).toBeInTheDocument();
        expect(window.location.hash).toBe('#/central/detail');
        expect(drillInitialSpy.mock.calls.length).toBeGreaterThan(0);
        expect(drillExitSpy.mock.calls.length).toBeGreaterThan(0);
      });
      expect(drillInitialSpy.mock.calls.every(([dir]) => dir === -1)).toBe(true);
      expect(drillExitSpy.mock.calls.every(([dir]) => dir === -1)).toBe(true);
    } finally {
      drillInitialSpy.mockRestore();
      drillExitSpy.mockRestore();
    }
    expect(screen.queryByTestId('not-found-screen')).not.toBeInTheDocument();
    expect(screen.getByTestId('desktop-tab-central')).toHaveAttribute('aria-selected', 'true');
  });
});
