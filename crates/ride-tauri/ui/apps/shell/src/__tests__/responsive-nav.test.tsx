import type { ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { RideMotionProvider } from '@ride/ui';
import type { SyncedUiModule } from '@ride/sdk';
import '../i18n';
import i18n from '../i18n';
import { DesktopWindowControls } from '../layout/DesktopWindowChrome';
import { ResponsiveScaffold, type ResponsiveScaffoldProps } from '../layout/ResponsiveScaffold';
import { handleRideBack, installRideBackHandler } from '../state/backStack';
import { classifyBreakpoint, type Breakpoint } from '../state/useBreakpoint';

const chatMod: SyncedUiModule = {
  id: 'demo/chat',
  storage_key: 'demo_chat--000000000000',
  version: '0.1.0',
  ui: {
    trust: 'sandboxed',
    mode: 'iframe',
    assets: 'ui',
    entry: 'ui/index.html',
    capabilities: [],
    routes: [
      {
        path: '/index',
        title: 'Chat',
        placement: 'sidebar',
        icon: 'chat',
        order: 1,
        is_default: true,
      },
      {
        path: '/prefs',
        title: 'Prefs',
        placement: 'settings_tab',
        icon: 'settings',
        order: 10,
      },
    ],
  },
  ui_sha256: 'sha-chat',
  cache_dir: null,
};

function renderScaffold(
  overrides: Partial<ResponsiveScaffoldProps> = {},
  children: ReactNode = <div>Body</div>,
) {
  const props: Omit<ResponsiveScaffoldProps, 'children'> = {
    breakpoint: 'compact',
    activeNav: 'mod:demo/chat:/index',
    onSelectNav: vi.fn(),
    daemonLabel: 'Local',
    onOpenDaemonPage: vi.fn(),
    uiModules: [chatMod],
    ...overrides,
  };
  return render(
    <RideMotionProvider>
      <ResponsiveScaffold {...props}>{children}</ResponsiveScaffold>
    </RideMotionProvider>,
  );
}

describe('5-breakpoint responsive navigation', () => {
  it('classifies M3 breakpoints accurately', () => {
    expect(classifyBreakpoint(390)).toBe('compact');
    expect(classifyBreakpoint(600)).toBe('medium');
    expect(classifyBreakpoint(839)).toBe('medium');
    expect(classifyBreakpoint(840)).toBe('expanded');
    expect(classifyBreakpoint(1200)).toBe('large');
    expect(classifyBreakpoint(1600)).toBe('extra-large');
  });

  it('renders the three-FAB top bar at every breakpoint with no rail, bottom bar, or compact header', async () => {
    await i18n.changeLanguage('en');
    for (const breakpoint of ['compact', 'medium', 'expanded', 'large', 'extra-large'] as Breakpoint[]) {
      const { unmount } = renderScaffold({ breakpoint });
      expect(screen.getByTestId('top-fab-bar')).toBeInTheDocument();
      expect(screen.getByTestId('top-fab-drawer-trigger')).toBeInTheDocument();
      expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Chat');
      expect(screen.queryByTestId('top-fab-action')).not.toBeInTheDocument();
      expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
      expect(screen.queryByTestId('navigation-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('compact-header')).not.toBeInTheDocument();
      unmount();
    }
  });

  it('keeps the closed drawer trigger a fixed menu icon across routes', async () => {
    await i18n.changeLanguage('en');
    const scaffold = (activeNav: ResponsiveScaffoldProps['activeNav']) => (
      <RideMotionProvider>
        <ResponsiveScaffold
          breakpoint="expanded"
          activeNav={activeNav}
          onSelectNav={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
          uiModules={[chatMod]}
        >
          <div>Body</div>
        </ResponsiveScaffold>
      </RideMotionProvider>
    );
    const { rerender } = render(scaffold('mod:demo/chat:/index'));
    const triggerIconOf = () =>
      screen.getByTestId('top-fab-drawer-trigger').querySelector('svg')?.innerHTML;
    const chatIcon = triggerIconOf();
    expect(chatIcon).toBeTruthy();
    expect(screen.getByTestId('top-fab-drawer-trigger').querySelector('img')).toBeNull();

    rerender(scaffold('mod:demo/chat:/prefs'));
    expect(triggerIconOf()).toBe(chatIcon);

    rerender(scaffold('mod:demo/chat:/home'));
    expect(triggerIconOf()).toBe(chatIcon);
    expect(screen.getByTestId('top-fab-drawer-trigger').querySelector('img')).toBeNull();
  });

  it('defaults the center capsule to the active route title and renders decl title/action FABs', async () => {
    await i18n.changeLanguage('en');
    const onTopAction = vi.fn();
    const { rerender } = render(
      <RideMotionProvider>
        <ResponsiveScaffold
          breakpoint="expanded"
          activeNav="mod:demo/chat:/prefs"
          onSelectNav={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
          uiModules={[chatMod]}
          topBar={{
            title: 'Agent Alpha',
            titleActionId: 'chat:switch-agent',
            primaryAction: { id: 'chat:new', label: 'New chat', icon: 'plus' },
          }}
          onTopAction={onTopAction}
        >
          <div>Body</div>
        </ResponsiveScaffold>
      </RideMotionProvider>,
    );

    const capsule = screen.getByTestId('top-fab-title');
    expect(capsule).toHaveTextContent('Agent Alpha');
    fireEvent.click(capsule);
    expect(onTopAction).toHaveBeenCalledWith('chat:switch-agent');

    const action = screen.getByTestId('top-fab-action');
    expect(action).toHaveAttribute('data-action-id', 'chat:new');
    expect(action).toHaveAttribute('aria-label', 'New chat');
    const morphSurface = screen.getByTestId('nav-drawer-panel');
    expect(morphSurface.className).toContain('glass-pane-drawer');
    for (const el of [capsule, action]) {
      expect(el.className).toContain('glass-pane-card');
      expect(el.className).toContain('text-foreground');
      expect(el.className).not.toContain('glass-pane-cobalt');
      expect(el.className).not.toContain('bg-primary');
      expect(el.className).not.toContain('text-primary');
    }
    expect(screen.getByTestId('top-fab-drawer-trigger').className).not.toContain('bg-primary');
    fireEvent.click(action);
    expect(onTopAction).toHaveBeenCalledWith('chat:new');

    rerender(
      <RideMotionProvider>
        <ResponsiveScaffold
          breakpoint="expanded"
          activeNav="mod:demo/chat:/prefs"
          onSelectNav={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
          uiModules={[chatMod]}
          topBar={null}
          onTopAction={onTopAction}
        >
          <div>Body</div>
        </ResponsiveScaffold>
      </RideMotionProvider>,
    );
    expect(screen.getByTestId('top-fab-title')).toHaveTextContent('Prefs');
    expect(screen.queryByTestId('top-fab-action')).not.toBeInTheDocument();
  });

  it('opens the morph drawer with all shell functions, then closes on nav select before switching', async () => {
    await i18n.changeLanguage('en');
    const onSelectNav = vi.fn();
    const onOpenDaemonPage = vi.fn();
    const onOpenCommandPalette = vi.fn();
    renderScaffold({
      onSelectNav,
      onOpenDaemonPage,
      onOpenCommandPalette,
      topBar: {
        title: 'Chat',
        primaryAction: { id: 'chat:new', label: 'New chat', icon: 'plus' },
      },
    });

    const trigger = screen.getByTestId('top-fab-drawer-trigger');
    expect(trigger).toHaveAttribute('aria-expanded', 'false');
    const panelBeforeOpen = screen.getByTestId('nav-drawer-panel');
    const contentBeforeOpen = screen.getByTestId('nav-drawer-content');
    expect(panelBeforeOpen.style.width).toBe('48px');
    expect(panelBeforeOpen.style.height).toBe('48px');
    expect(contentBeforeOpen).toHaveAttribute('inert');
    expect(contentBeforeOpen.style.visibility).toBe('hidden');
    expect(trigger).not.toHaveAttribute('inert');
    const leftSlot = screen.getByTestId('top-fab-left-slot');
    expect(leftSlot.className).toContain('w-[var(--ride-top-fab-size,48px)]');
    // The bar itself is pointer-events-none; without an explicit opt-in the
    // morph surface inherits `none` and real touches fall through to the
    // guest iframe (jsdom clicks cannot hit-test, so assert the class).
    expect(screen.getByTestId('top-fab-bar').className).toContain('pointer-events-none');
    expect(panelBeforeOpen.className).toContain('pointer-events-auto');
    const leftSlotClassBeforeOpen = leftSlot.className;
    fireEvent.click(trigger);

    const panel = await screen.findByTestId('nav-drawer-panel');
    expect(panel).toBe(panelBeforeOpen);
    const content = screen.getByTestId('nav-drawer-content');
    expect(content).toBe(contentBeforeOpen);
    expect(panel.className).toContain('fixed');
    expect(panel.className).toContain('glass-pane-drawer');
    expect(panel.style.borderRadius).toBe('24px');
    expect(panel.style.contain).toContain('layout');
    await waitFor(() => {
      expect(panel.style.width).toBe('308px');
    });
    expect(content).toHaveAttribute('role', 'dialog');
    expect(content).toHaveAttribute('aria-modal', 'true');
    expect(content).not.toHaveAttribute('aria-hidden');
    expect(content).not.toHaveAttribute('inert');
    expect(content.style.visibility).toBe('visible');
    expect(content.style.transform).not.toContain('scale');
    expect(content.style.transform).not.toContain('translate');
    expect(leftSlot.className).toBe(leftSlotClassBeforeOpen);
    expect(trigger).toBeInTheDocument();
    expect(trigger).toHaveAttribute('aria-expanded', 'true');
    expect(trigger).toHaveAttribute('inert');
    const scrim = screen.getByTestId('nav-drawer-scrim');
    expect(scrim).toBeInTheDocument();
    expect(scrim.className).toContain('pointer-events-auto');
    expect(scrim.className).not.toContain('backdrop-blur');
    // Title capsule and primary FAB stay presented under the scrim while
    // the drawer is open instead of fading out.
    for (const fab of [screen.getByTestId('top-fab-title'), screen.getByTestId('top-fab-action')]) {
      expect(fab.parentElement?.className).not.toContain('opacity-0');
      expect(fab.parentElement?.className).not.toContain('pointer-events-none');
      expect(fab.parentElement).not.toHaveAttribute('inert');
      expect(fab.parentElement).not.toHaveAttribute('aria-hidden');
    }
    expect(screen.getByTestId('nav-drawer-search')).toBeInTheDocument();
    expect(screen.getByTestId('daemon-switch-btn')).toBeInTheDocument();
    // Theme/language live in Settings, not the drawer.
    expect(screen.queryByTestId('theme-menu-btn')).not.toBeInTheDocument();
    expect(screen.queryByTestId('locale-menu-btn')).not.toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByTestId('nav-drawer-search'));

    fireEvent.click(screen.getByTestId('nav-drawer-item-mod:demo/chat:/index'));
    expect(onSelectNav).toHaveBeenCalledWith('mod:demo/chat:/index');
    await waitFor(() => {
      expect(content.style.visibility).toBe('hidden');
    });
    expect(panel).toBeInTheDocument();
    expect(content).toHaveAttribute('inert');
    await waitFor(() => {
      expect(panel.style.width).toBe('48px');
    });
    expect(screen.getByTestId('nav-drawer-scrim').className).toContain('pointer-events-none');
    await waitFor(() => {
      expect(document.activeElement).toBe(screen.getByTestId('top-fab-drawer-trigger'));
    });
  });

  it('closes the drawer via scrim, Escape, and the Android back stack', async () => {
    await i18n.changeLanguage('en');
    const uninstall = installRideBackHandler();
    try {
      renderScaffold();

      const content = screen.getByTestId('nav-drawer-content');
      const expectClosed = () =>
        waitFor(() => {
          expect(content.style.visibility).toBe('hidden');
        });

      fireEvent.click(screen.getByTestId('top-fab-drawer-trigger'));
      await screen.findByTestId('nav-drawer-panel');
      expect(screen.getByTestId('nav-drawer-scrim').className).toContain('pointer-events-auto');
      fireEvent.click(screen.getByTestId('nav-drawer-scrim'));
      await expectClosed();
      expect(content).toHaveAttribute('inert');

      fireEvent.click(screen.getByTestId('top-fab-drawer-trigger'));
      await screen.findByTestId('nav-drawer-panel');
      fireEvent.keyDown(window, { key: 'Escape' });
      await expectClosed();

      fireEvent.click(screen.getByTestId('top-fab-drawer-trigger'));
      await screen.findByTestId('nav-drawer-panel');
      act(() => {
        expect(handleRideBack()).toBe(true);
      });
      await expectClosed();
      expect(handleRideBack()).toBe(false);
    } finally {
      uninstall();
    }
  });

  it('does not bind Cmd/Ctrl+B to anything after the rail is gone', async () => {
    await i18n.changeLanguage('en');
    renderScaffold({ breakpoint: 'expanded' });
    fireEvent.keyDown(window, { key: 'b', ctrlKey: true });
    fireEvent.keyDown(window, { key: 'b', metaKey: true });
    expect(screen.getByTestId('top-fab-drawer-trigger')).toBeInTheDocument();
    const panel = screen.getByTestId('nav-drawer-panel');
    expect(panel.style.width).toBe('48px');
    const content = screen.getByTestId('nav-drawer-content');
    expect(content).toHaveAttribute('inert');
    expect(content.style.visibility).toBe('hidden');
  });

  it('renders a single macOS traffic-light drag strip above the FAB row without making FABs draggable', async () => {
    await i18n.changeLanguage('en');
    const win = window as unknown as {
      __TAURI_INTERNALS__?: { invoke: unknown; transformCallback?: unknown; unregisterCallback?: unknown };
      __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener: unknown };
    };
    const prevTauri = win.__TAURI_INTERNALS__;
    const prevEventInternals = win.__TAURI_EVENT_PLUGIN_INTERNALS__;
    const origUa = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');
    win.__TAURI_INTERNALS__ = {
      invoke: vi.fn().mockResolvedValue(false),
      transformCallback: vi.fn(() => 1),
      unregisterCallback: vi.fn(),
    };
    win.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: vi.fn() };
    Object.defineProperty(Navigator.prototype, 'userAgent', {
      configurable: true,
      get: () => 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)',
    });

    try {
      const { container, unmount } = renderScaffold({ breakpoint: 'large' });
      await waitFor(() => {
        expect(screen.getByTestId('macos-traffic-light-spacer')).toBeInTheDocument();
      });
      const spacer = screen.getByTestId('macos-traffic-light-spacer');
      expect(spacer).toHaveAttribute('data-tauri-drag-region');
      expect(spacer.className).toContain('fixed');
      expect(spacer.className).toContain('inset-x-0');
      expect(spacer.className).toContain('top-0');
      expect(spacer.className).toContain('z-[200]');
      expect(spacer.className).toContain('h-9');
      expect(spacer.className).toContain('bg-transparent');
      const mainEl = container.querySelector('main[data-slot="scaffold-main"]') as HTMLElement;
      const scaffoldRoot = container.querySelector('[data-breakpoint]') as HTMLElement;
      expect(scaffoldRoot.className).toContain('border-0!');
      expect(mainEl).not.toContainElement(spacer);
      expect(mainEl.style.getPropertyValue('--ride-top-bar-offset')).toBe('36px');
      expect(document.documentElement.style.getPropertyValue('--ride-chrome-top')).toBe('96px');
      expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
      expect(screen.getByTestId('top-fab-drawer-trigger')).not.toHaveAttribute('data-tauri-drag-region');
      expect(screen.getByTestId('top-fab-drawer-trigger').className).not.toContain('ride-pressable');
      expect(screen.getByTestId('top-fab-bar')).toBeInTheDocument();
      expect(screen.queryByTestId('main-drag-region')).not.toBeInTheDocument();
      unmount();
    } finally {
      if (prevTauri === undefined) delete win.__TAURI_INTERNALS__;
      else win.__TAURI_INTERNALS__ = prevTauri;
      if (prevEventInternals === undefined) delete win.__TAURI_EVENT_PLUGIN_INTERNALS__;
      else win.__TAURI_EVENT_PLUGIN_INTERNALS__ = prevEventInternals;
      if (origUa) Object.defineProperty(Navigator.prototype, 'userAgent', origUa);
    }
  });

  it('keeps the custom DesktopTitlebar on Windows/Linux and omits all desktop chrome on mobile', async () => {
    await i18n.changeLanguage('en');
    const win = window as unknown as {
      __TAURI_INTERNALS__?: { invoke: unknown; transformCallback?: unknown; unregisterCallback?: unknown };
      __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener: unknown };
    };
    const prevTauri = win.__TAURI_INTERNALS__;
    const prevEventInternals = win.__TAURI_EVENT_PLUGIN_INTERNALS__;
    const origUa = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');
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

    try {
      const { container, rerender, unmount } = renderScaffold({ breakpoint: 'large' });
      const titlebar = await screen.findByTestId('desktop-titlebar');
      expect(titlebar.className).toContain('fixed');
      expect(titlebar.className).toContain('inset-x-0');
      expect(titlebar.className).toContain('top-0');
      expect(titlebar.className).toContain('z-[200]');
      expect(titlebar.className).toContain('h-9');
      expect(titlebar.className).toContain('items-stretch');
      expect(titlebar.className).toContain('pr-0');
      expect(titlebar.className).toContain('border-0');
      expect(titlebar.className).toContain('bg-transparent');
      expect(titlebar.className).not.toContain('glass-pane-cobalt');
      expect(titlebar.textContent).toBe('');
      const mainEl = container.querySelector('main[data-slot="scaffold-main"]') as HTMLElement;
      expect(mainEl).not.toContainElement(titlebar);
      expect(mainEl.style.getPropertyValue('--ride-top-bar-offset')).toBe('48px');
      expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
      const minBtn = screen.getByTestId('window-minimize-btn');
      const maxBtn = screen.getByTestId('window-maximize-btn');
      const closeBtn = screen.getByTestId('window-close-btn');
      for (const btn of [minBtn, maxBtn, closeBtn]) {
        expect(btn.className).toContain('w-[46px]');
        expect(btn.className).toContain('h-full');
        expect(btn.className).toContain('rounded-none');
      }
      expect(closeBtn.className).toContain('hover:bg-[#e81123]');
      expect(closeBtn.className).toContain('hover:text-white');
      expect(screen.getByTestId('top-fab-bar')).toBeInTheDocument();
      // The custom titlebar overlays inside <main>, so chromeTop includes the
      // 48px top-bar offset plus the 48px FAB row and 12px bottom gap (108px).
      expect(document.documentElement.style.getPropertyValue('--ride-chrome-top')).toBe('108px');

      Object.defineProperty(Navigator.prototype, 'userAgent', {
        configurable: true,
        get: () => 'Mozilla/5.0 (Linux; Android 14; Pixel 8)',
      });
      rerender(<div>remounted below</div>);
      unmount();
      renderScaffold({ breakpoint: 'compact' });
      expect(screen.queryByTestId('desktop-titlebar')).not.toBeInTheDocument();
      expect(screen.getByTestId('top-fab-bar')).toBeInTheDocument();
      expect(document.documentElement.style.getPropertyValue('--ride-chrome-top')).toBe('72px');
    } finally {
      if (prevTauri === undefined) delete win.__TAURI_INTERNALS__;
      else win.__TAURI_INTERNALS__ = prevTauri;
      if (prevEventInternals === undefined) delete win.__TAURI_EVENT_PLUGIN_INTERNALS__;
      else win.__TAURI_EVENT_PLUGIN_INTERNALS__ = prevEventInternals;
      if (origUa) Object.defineProperty(Navigator.prototype, 'userAgent', origUa);
    }
  });

  it('switches maximize/restore labels and dispatches window actions in DesktopWindowControls', async () => {
    await i18n.changeLanguage('en');
    const win = window as unknown as {
      __TAURI_INTERNALS__?: { invoke: unknown };
    };
    const prevTauri = win.__TAURI_INTERNALS__;
    const invokeMock = vi.fn().mockResolvedValue(true);
    win.__TAURI_INTERNALS__ = { invoke: invokeMock };

    try {
      const { rerender } = render(
        <DesktopWindowControls windowState={{ fullscreen: false, maximized: false }} />,
      );

      const minBtn = screen.getByTestId('window-minimize-btn');
      const maxBtn = screen.getByTestId('window-maximize-btn');
      const closeBtn = screen.getByTestId('window-close-btn');

      expect(minBtn).toHaveAttribute('aria-label', 'Minimize');
      expect(maxBtn).toHaveAttribute('aria-label', 'Maximize');
      expect(maxBtn).toHaveAttribute('title', 'Maximize');
      expect(closeBtn).toHaveAttribute('aria-label', 'Close');

      fireEvent.click(minBtn);
      fireEvent.click(maxBtn);
      fireEvent.click(closeBtn);

      await waitFor(() => {
        expect(invokeMock).toHaveBeenCalledWith(
          'window_action',
          { action: 'minimize' },
          undefined,
        );
        expect(invokeMock).toHaveBeenCalledWith(
          'window_action',
          { action: 'toggle_maximize' },
          undefined,
        );
        expect(invokeMock).toHaveBeenCalledWith(
          'window_action',
          { action: 'close' },
          undefined,
        );
      });

      rerender(<DesktopWindowControls windowState={{ fullscreen: false, maximized: true }} />);
      expect(screen.getByTestId('window-maximize-btn')).toHaveAttribute(
        'aria-label',
        'Restore Down',
      );
      expect(screen.getByTestId('window-maximize-btn')).toHaveAttribute('title', 'Restore Down');
    } finally {
      if (prevTauri === undefined) delete win.__TAURI_INTERNALS__;
      else win.__TAURI_INTERNALS__ = prevTauri;
    }
  });
});
