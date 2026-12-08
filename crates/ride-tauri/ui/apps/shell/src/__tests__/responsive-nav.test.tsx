import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '../i18n';
import i18n from '../i18n';
import { ResponsiveScaffold } from '../layout/ResponsiveScaffold';
import { classifyBreakpoint } from '../state/useBreakpoint';

describe('5-breakpoint responsive navigation', () => {
  it('classifies M3 breakpoints accurately', () => {
    expect(classifyBreakpoint(390)).toBe('compact');
    expect(classifyBreakpoint(600)).toBe('medium');
    expect(classifyBreakpoint(839)).toBe('medium');
    expect(classifyBreakpoint(840)).toBe('expanded');
    expect(classifyBreakpoint(1200)).toBe('large');
    expect(classifyBreakpoint(1600)).toBe('extra-large');
  });

  it('renders bottom Navigation Bar on compact (<600px) without a Daemon nav tab', async () => {
    await i18n.changeLanguage('en');
    render(
      <ResponsiveScaffold
        breakpoint="compact"
        activeNav="mod:demo/chat:/index"
        onSelectNav={vi.fn()}
        sidebarExpanded={true}
        onToggleSidebar={vi.fn()}
        theme="system"
        onChangeTheme={vi.fn()}
        locale="en"
        onChangeLocale={vi.fn()}
        daemonLabel="Local"
        onOpenDaemonPage={vi.fn()}
      >
        <div>Body</div>
      </ResponsiveScaffold>,
    );
    const bar = screen.getByTestId('navigation-bar');
    expect(bar).toBeInTheDocument();
    expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
    expect(bar).not.toHaveTextContent('Daemon');
  });

  it('renders collapsed Navigation Rail on medium (600-839px)', () => {
    render(
      <ResponsiveScaffold
        breakpoint="medium"
        activeNav="mod:demo/workspace:/index"
        onSelectNav={vi.fn()}
        sidebarExpanded={true}
        onToggleSidebar={vi.fn()}
        theme="system"
        onChangeTheme={vi.fn()}
        locale="en"
        onChangeLocale={vi.fn()}
        daemonLabel="Local"
        onOpenDaemonPage={vi.fn()}
      >
        <div>Body</div>
      </ResponsiveScaffold>,
    );
    const rail = screen.getByTestId('navigation-rail');
    expect(rail).toHaveAttribute('data-expanded', 'false');
    expect(screen.queryByTestId('rail-toggle-btn')).not.toBeInTheDocument();
  });

  it('toggles expanded Navigation Rail on Cmd/Ctrl+B for >=840px without a Daemon nav tab', async () => {
    await i18n.changeLanguage('en');
    const onToggleSidebar = vi.fn();
    render(
      <ResponsiveScaffold
        breakpoint="expanded"
        activeNav="mod:demo/chat:/index"
        onSelectNav={vi.fn()}
        sidebarExpanded={true}
        onToggleSidebar={onToggleSidebar}
        theme="system"
        onChangeTheme={vi.fn()}
        locale="en"
        onChangeLocale={vi.fn()}
        daemonLabel="Local"
        onOpenDaemonPage={vi.fn()}
      >
        <div>Body</div>
      </ResponsiveScaffold>,
    );
    const rail = screen.getByTestId('navigation-rail');
    expect(rail).toHaveAttribute('data-expanded', 'true');
    expect(screen.queryByRole('button', { name: 'Daemon' })).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'b', ctrlKey: true });
    fireEvent.keyDown(window, { key: 'b', metaKey: true });
    expect(onToggleSidebar).toHaveBeenCalledTimes(2);
  });

  it('renders desktop drag regions across sidebar rail and main content on macOS Tauri without blocking interactive controls', async () => {
    await i18n.changeLanguage('en');
    const win = window as unknown as {
      __TAURI_INTERNALS__?: {
        invoke: (cmd: string, args?: unknown) => Promise<unknown>;
        transformCallback?: (cb?: unknown, once?: boolean) => number;
        unregisterCallback?: (id: number) => void;
      };
      __TAURI_EVENT_PLUGIN_INTERNALS__?: {
        unregisterListener: (event: string, eventId: number) => void;
      };
    };
    const prevTauri = win.__TAURI_INTERNALS__;
    const prevEventInternals = win.__TAURI_EVENT_PLUGIN_INTERNALS__;
    const origUa = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');

    win.__TAURI_INTERNALS__ = {
      invoke: vi.fn().mockResolvedValue(false),
      transformCallback: vi.fn(() => 1),
      unregisterCallback: vi.fn(),
    };
    win.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: vi.fn(),
    };
    Object.defineProperty(Navigator.prototype, 'userAgent', {
      configurable: true,
      get: () => 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)',
    });

    try {
      const onToggleSidebar = vi.fn();
      const { container, rerender, unmount } = render(
        <ResponsiveScaffold
          breakpoint="large"
          activeNav="mod:demo/chat:/index"
          onSelectNav={vi.fn()}
          sidebarExpanded={true}
          onToggleSidebar={onToggleSidebar}
          theme="system"
          onChangeTheme={vi.fn()}
          locale="en"
          onChangeLocale={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
        >
          <div data-testid="body-child">Body</div>
        </ResponsiveScaffold>,
      );

      await waitFor(() => {
        expect(win.__TAURI_INTERNALS__?.invoke).toHaveBeenCalledWith(
          'window_action',
          { action: 'is_fullscreen' },
          undefined,
        );
      });

      // ONLY the top ~38px band (sidebar top spacer + main top strip) carries data-tauri-drag-region
      const railSpacer = screen.getByTestId('macos-traffic-light-spacer');
      const mainStrip = screen.getByTestId('main-drag-region');
      const railHeader = screen.getByTestId('rail-header');
      expect(railSpacer).toHaveAttribute('data-tauri-drag-region');
      expect(railSpacer.className).toContain('h-[38px]');
      expect(railSpacer.className).not.toContain('fixed');
      expect(mainStrip).toHaveAttribute('data-tauri-drag-region');
      expect(mainStrip.className).toContain('h-[38px]');
      expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(2);

      // Lower sidebar header, navigation rail, and main body MUST NOT carry data-tauri-drag-region
      expect(railHeader).not.toHaveAttribute('data-tauri-drag-region');
      expect(screen.getByTestId('navigation-rail')).not.toHaveAttribute('data-tauri-drag-region');
      expect(screen.getByTestId('body-child')).not.toHaveAttribute('data-tauri-drag-region');

      // Sidebar toggle and daemon button remain clickable
      const toggleBtn = screen.getByTestId('rail-toggle-btn');
      expect(toggleBtn).not.toHaveAttribute('data-tauri-drag-region');
      fireEvent.click(toggleBtn);
      expect(onToggleSidebar).toHaveBeenCalledTimes(1);

      // Compact desktop window (<600px) on macOS clears traffic lights (pl-20) and remains draggable
      rerender(
        <ResponsiveScaffold
          breakpoint="compact"
          activeNav="mod:demo/chat:/index"
          onSelectNav={vi.fn()}
          sidebarExpanded={true}
          onToggleSidebar={onToggleSidebar}
          theme="system"
          onChangeTheme={vi.fn()}
          locale="en"
          onChangeLocale={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
        >
          <div data-testid="body-child">Body</div>
        </ResponsiveScaffold>,
      );
      const compactHeader = screen.getByTestId('compact-header');
      expect(compactHeader).toHaveAttribute('data-tauri-drag-region');
      expect(compactHeader.className).toContain('pl-20');
      unmount();
    } finally {
      if (prevTauri === undefined) {
        delete win.__TAURI_INTERNALS__;
      } else {
        win.__TAURI_INTERNALS__ = prevTauri;
      }
      if (prevEventInternals === undefined) {
        delete win.__TAURI_EVENT_PLUGIN_INTERNALS__;
      } else {
        win.__TAURI_EVENT_PLUGIN_INTERNALS__ = prevEventInternals;
      }
      if (origUa) {
        Object.defineProperty(Navigator.prototype, 'userAgent', origUa);
      }
    }
  });

  it('renders custom DesktopTitlebar on Windows/Linux Tauri and omits desktop drag chrome on mobile', async () => {
    await i18n.changeLanguage('en');
    const win = window as unknown as {
      __TAURI_INTERNALS__?: {
        invoke: (cmd: string, args?: unknown) => Promise<unknown>;
        transformCallback?: (cb?: unknown, once?: boolean) => number;
        unregisterCallback?: (id: number) => void;
      };
      __TAURI_EVENT_PLUGIN_INTERNALS__?: {
        unregisterListener: (event: string, eventId: number) => void;
      };
    };
    const prevTauri = win.__TAURI_INTERNALS__;
    const prevEventInternals = win.__TAURI_EVENT_PLUGIN_INTERNALS__;
    const origUa = Object.getOwnPropertyDescriptor(Navigator.prototype, 'userAgent');

    win.__TAURI_INTERNALS__ = {
      invoke: vi.fn().mockResolvedValue(false),
      transformCallback: vi.fn(() => 1),
      unregisterCallback: vi.fn(),
    };
    win.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: vi.fn(),
    };
    Object.defineProperty(Navigator.prototype, 'userAgent', {
      configurable: true,
      get: () => 'Mozilla/5.0 (Windows NT 10.0; Win64; x64)',
    });

    try {
      const { container, rerender, unmount } = render(
        <ResponsiveScaffold
          breakpoint="large"
          activeNav="mod:demo/chat:/index"
          onSelectNav={vi.fn()}
          sidebarExpanded={true}
          onToggleSidebar={vi.fn()}
          theme="system"
          onChangeTheme={vi.fn()}
          locale="en"
          onChangeLocale={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
        >
          <div>Body</div>
        </ResponsiveScaffold>,
      );

      await waitFor(() => {
        expect(win.__TAURI_INTERNALS__?.invoke).toHaveBeenCalledWith(
          'window_action',
          { action: 'is_fullscreen' },
          undefined,
        );
      });

      expect(screen.getByTestId('desktop-titlebar')).toHaveAttribute('data-tauri-drag-region');
      expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
      expect(screen.getByTestId('rail-header')).not.toHaveAttribute('data-tauri-drag-region');
      expect(screen.getByTestId('window-minimize-btn')).toBeInTheDocument();
      expect(screen.getByTestId('window-maximize-btn')).toBeInTheDocument();
      expect(screen.getByTestId('window-close-btn')).toBeInTheDocument();

      Object.defineProperty(Navigator.prototype, 'userAgent', {
        configurable: true,
        get: () => 'Mozilla/5.0 (Linux; Android 14; Pixel 8)',
      });
      rerender(
        <ResponsiveScaffold
          breakpoint="compact"
          activeNav="mod:demo/chat:/index"
          onSelectNav={vi.fn()}
          sidebarExpanded={true}
          onToggleSidebar={vi.fn()}
          theme="system"
          onChangeTheme={vi.fn()}
          locale="en"
          onChangeLocale={vi.fn()}
          daemonLabel="Local"
          onOpenDaemonPage={vi.fn()}
        >
          <div>Body</div>
        </ResponsiveScaffold>,
      );

      expect(screen.queryByTestId('desktop-titlebar')).not.toBeInTheDocument();
      const mobileHeader = screen.getByTestId('compact-header');
      expect(mobileHeader).not.toHaveAttribute('data-tauri-drag-region');
      expect(mobileHeader.className).not.toContain('pl-20');
      unmount();
    } finally {
      if (prevTauri === undefined) {
        delete win.__TAURI_INTERNALS__;
      } else {
        win.__TAURI_INTERNALS__ = prevTauri;
      }
      if (prevEventInternals === undefined) {
        delete win.__TAURI_EVENT_PLUGIN_INTERNALS__;
      } else {
        win.__TAURI_EVENT_PLUGIN_INTERNALS__ = prevEventInternals;
      }
      if (origUa) {
        Object.defineProperty(Navigator.prototype, 'userAgent', origUa);
      }
    }
  });
});
