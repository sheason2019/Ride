import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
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
        activeNav="chat"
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
        activeNav="workspace"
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
        activeNav="chat"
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
});
