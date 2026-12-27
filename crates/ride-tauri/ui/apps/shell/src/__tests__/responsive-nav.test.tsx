import type { ReactNode } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { RideMotionProvider } from '@ride/ui';
import '../i18n';
import i18n from '../i18n';
import { DesktopWindowControls } from '../layout/DesktopWindowChrome';
import { ResponsiveScaffold, type ResponsiveScaffoldProps } from '../layout/ResponsiveScaffold';
import { classifyBreakpoint, type Breakpoint } from '../state/useBreakpoint';

function renderScaffold(
  overrides: Partial<ResponsiveScaffoldProps> = {},
  children: ReactNode = <div>Body</div>,
) {
  const props: Omit<ResponsiveScaffoldProps, 'children'> = {
    breakpoint: 'compact',
    ...overrides,
  };
  return render(
    <RideMotionProvider>
      <ResponsiveScaffold {...props}>{children}</ResponsiveScaffold>
    </RideMotionProvider>,
  );
}

describe('5-breakpoint pure scaffold & desktop window chrome', () => {
  it('classifies M3 breakpoints accurately', () => {
    expect(classifyBreakpoint(390)).toBe('compact');
    expect(classifyBreakpoint(600)).toBe('medium');
    expect(classifyBreakpoint(839)).toBe('medium');
    expect(classifyBreakpoint(840)).toBe('expanded');
    expect(classifyBreakpoint(1200)).toBe('large');
    expect(classifyBreakpoint(1600)).toBe('extra-large');
  });

  it('renders a pure full-screen scaffold without host top bar, nav drawer, rail, or bottom bar', async () => {
    await i18n.changeLanguage('en');
    for (const breakpoint of ['compact', 'medium', 'expanded', 'large', 'extra-large'] as Breakpoint[]) {
      const { unmount } = renderScaffold({ breakpoint });
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-drawer-trigger')).not.toBeInTheDocument();
      expect(screen.queryByTestId('nav-drawer-panel')).not.toBeInTheDocument();
      expect(screen.queryByTestId('navigation-rail')).not.toBeInTheDocument();
      expect(screen.queryByTestId('navigation-bar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('compact-header')).not.toBeInTheDocument();
      expect(screen.getByText('Body')).toBeInTheDocument();
      unmount();
    }
  });

  it('renders a single macOS traffic-light drag strip and reports windowChromeTopPx', async () => {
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
      const onWindowChromeTopChange = vi.fn();
      const { container, unmount } = renderScaffold({
        breakpoint: 'large',
        onWindowChromeTopChange,
      });
      await waitFor(() => {
        expect(screen.getByTestId('macos-traffic-light-spacer')).toBeInTheDocument();
      });
      const spacer = screen.getByTestId('macos-traffic-light-spacer');
      expect(spacer).toHaveAttribute('data-tauri-drag-region');
      expect(spacer.className).toContain('fixed');
      expect(spacer.className).toContain('inset-x-0');
      expect(spacer.className).toContain('top-0');
      expect(spacer.className).toContain('z-[200]');
      expect(spacer.className).toContain('h-10');
      expect(spacer.className).toContain('bg-transparent');
      const mainEl = container.querySelector('main[data-slot="scaffold-main"]') as HTMLElement;
      const scaffoldRoot = container.querySelector('[data-breakpoint]') as HTMLElement;
      expect(scaffoldRoot.className).toContain('bg-transparent');
      expect(scaffoldRoot.className).not.toContain('glass-pane-vellum');
      expect(scaffoldRoot.className).not.toContain('ride-tier2-caustic');
      expect(mainEl).not.toContainElement(spacer);
      expect(mainEl.style.contain).toBe('layout');
      expect(onWindowChromeTopChange).toHaveBeenCalledWith(40);
      expect(container.querySelectorAll('[data-tauri-drag-region]')).toHaveLength(1);
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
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
      const onWindowChromeTopChange = vi.fn();
      const { container, rerender, unmount } = renderScaffold({
        breakpoint: 'large',
        onWindowChromeTopChange,
      });
      const titlebar = await screen.findByTestId('desktop-titlebar');
      expect(titlebar.className).toContain('fixed');
      expect(titlebar.className).toContain('inset-x-0');
      expect(titlebar.className).toContain('top-0');
      expect(titlebar.className).toContain('z-[200]');
      expect(titlebar.className).toContain('h-10');
      expect(titlebar.className).toContain('items-stretch');
      expect(titlebar.className).toContain('pr-0');
      expect(titlebar.className).toContain('border-0');
      expect(titlebar.className).toContain('bg-transparent');
      expect(titlebar.className).not.toContain('glass-pane-cobalt');
      expect(titlebar.textContent).toBe('');
      const mainEl = container.querySelector('main[data-slot="scaffold-main"]') as HTMLElement;
      expect(mainEl).not.toContainElement(titlebar);
      expect(onWindowChromeTopChange).toHaveBeenCalledWith(40);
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
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();

      Object.defineProperty(Navigator.prototype, 'userAgent', {
        configurable: true,
        get: () => 'Mozilla/5.0 (Linux; Android 14; Pixel 8)',
      });
      rerender(<div>remounted below</div>);
      unmount();
      const onMobileChromeTopChange = vi.fn();
      renderScaffold({ breakpoint: 'compact', onWindowChromeTopChange: onMobileChromeTopChange });
      expect(screen.queryByTestId('desktop-titlebar')).not.toBeInTheDocument();
      expect(screen.queryByTestId('top-fab-bar')).not.toBeInTheDocument();
      expect(onMobileChromeTopChange).toHaveBeenCalledWith(0);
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
