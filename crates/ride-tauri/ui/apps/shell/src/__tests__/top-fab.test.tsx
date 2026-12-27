import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/react';
import { Plus } from 'lucide-react';
import { TopFab } from '@ride/ui';

describe('TopFab', () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders a round stained-glass icon FAB with a required accessible label', () => {
    const onClick = vi.fn();
    render(
      <TopFab label="New chat" onClick={onClick}>
        <Plus size={20} />
      </TopFab>,
    );
    const fab = screen.getByRole('button', { name: 'New chat' });
    expect(fab).toHaveAttribute('data-shape', 'round');
    expect(fab.className).toContain('pointer-events-auto');
    expect(fab.className).toContain('select-none');
    expect(fab.className).not.toContain('select-text');
    expect(fab.className).toContain('glass-pane-overlay');
    expect(fab.className).not.toContain('glass-pane-card');
    expect(fab.className).toContain('text-foreground');
    expect(fab.className).not.toContain('glass-pane-cobalt');
    expect(fab.className).not.toContain('bg-primary');
    expect(fab.className).toContain('rounded-full');
    expect(fab.className).toContain('--ride-top-fab-size');
    fireEvent.click(fab);
    expect(onClick).toHaveBeenCalledTimes(1);
  });

  it('uses one material for round actions and the capsule title FAB', () => {
    render(
      <>
        <TopFab label="Save">
          <Plus size={20} />
        </TopFab>
        <TopFab shape="capsule" label="Switch agent">
          <span>Agent Alpha</span>
        </TopFab>
      </>,
    );
    const round = screen.getByRole('button', { name: 'Save' });
    const capsule = screen.getByRole('button', { name: 'Switch agent' });
    expect(capsule).toHaveAttribute('data-shape', 'capsule');
    expect(capsule).toHaveTextContent('Agent Alpha');
    for (const el of [round, capsule]) {
      expect(el.className).toContain('glass-pane-overlay');
      expect(el.className).not.toContain('glass-pane-card');
      expect(el.className).toContain('text-foreground');
      expect(el.className).not.toContain('bg-primary');
      expect(el.className).not.toContain('glass-pane-cobalt');
      expect(el.className).not.toContain('shadow-sm');
    }
  });

  it('renders a display-only capsule span when not interactive', () => {
    render(
      <TopFab shape="capsule" interactive={false} label="Workspace" data-testid="title-capsule">
        <span>Workspace</span>
      </TopFab>,
    );
    const capsule = screen.getByTestId('title-capsule');
    expect(capsule.tagName).toBe('SPAN');
    expect(capsule).toHaveAttribute('title', 'Workspace');
    expect(capsule.className).toContain('pointer-events-auto');
    expect(capsule.className).toContain('select-text');
    expect(capsule.className).toContain('cursor-text');
    expect(capsule.className).not.toContain('select-none');
    expect(capsule.className).not.toContain('ride-pressable');
    expect(screen.queryByRole('button', { name: 'Workspace' })).not.toBeInTheDocument();
  });

  it('suppresses press scaling under prefers-reduced-motion', () => {
    vi.spyOn(window, 'matchMedia').mockImplementation(
      (query: string) =>
        ({
          matches: query.includes('prefers-reduced-motion'),
          media: query,
          onchange: null,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          dispatchEvent: vi.fn(),
        }) as MediaQueryList,
    );
    render(<TopFab label="New chat"><Plus size={20} /></TopFab>);
    const fab = screen.getByRole('button', { name: 'New chat' });
    expect(fab.className).not.toContain('ride-pressable');
  });
});
