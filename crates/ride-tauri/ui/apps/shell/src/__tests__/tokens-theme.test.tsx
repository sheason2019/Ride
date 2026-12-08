import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import {
  DARK_TOKENS,
  getThemeTokenSnapshot,
  LIGHT_TOKENS,
  SEED_COLOR,
  STATIC_TOKENS,
} from '@ride/tokens';
import { useTheme } from '../state/useTheme';

function ThemeProbe({ pref }: { pref: 'system' | 'light' | 'dark' }) {
  const state = useTheme(pref);
  return <div data-testid="theme-resolved">{state.resolved}</div>;
}

describe('M3 tokens & theme switching', () => {
  it('locks #2563EB seed and emits complete light/dark token maps without unused M3 bloat', () => {
    expect(SEED_COLOR).toBe('#2563EB');
    expect(LIGHT_TOKENS['--primary']).toBe('#2563eb');
    expect(DARK_TOKENS['--primary']).toBe('#60a5fa');
    expect(LIGHT_TOKENS['--md-sys-color-primary']).toBe('#004AC6');
    expect(DARK_TOKENS['--md-sys-color-primary']).toBe('#b4c5ff');
    expect(LIGHT_TOKENS['--ride-semantic-success']).toBe('#1B6B3A');
    expect(DARK_TOKENS['--ride-semantic-success']).toBe('#7FD9A1');
    const snap = getThemeTokenSnapshot('dark');
    expect(DARK_TOKENS['--foreground']).toBe('#eef2fb');
    expect(DARK_TOKENS['--muted-foreground']).toBe('#b8c2d8');
    expect(snap['--muted-foreground']).toBe('#b8c2d8');
    expect(snap['--md-sys-color-surface']).toBe(DARK_TOKENS['--md-sys-color-surface']);
    expect(STATIC_TOKENS['--font-mono']).toBeTruthy();
    expect(snap['--md-sys-color-primary-container']).toBeUndefined();
    expect(snap['--md-sys-shape-corner-extra-large']).toBeUndefined();
  });

  it('uses CJK zero tracking, 14px/16px body scale, and avoids font-weight 600', () => {
    const tokensDir = path.resolve(import.meta.dirname, '../../../../packages/tokens/src');
    const css = fs.readFileSync(path.join(tokensDir, 'tokens.css'), 'utf8');
    const glassCss = fs.readFileSync(path.join(tokensDir, 'glass.css'), 'utf8');
    expect(css).toContain('--md-sys-typescale-body-medium-size: 0.875rem;');
    expect(css).toContain('--md-sys-typescale-body-large-size: 1rem;');
    expect(css).toContain('letter-spacing: 0;');
    expect(glassCss).toContain('prefers-reduced-motion: reduce');
    expect(css).not.toMatch(/weight:\s*600/);
  });

  it('switches data-theme and resolves system preference dynamically', () => {
    const { rerender } = render(<ThemeProbe pref="light" />);
    expect(document.documentElement.getAttribute('data-theme')).toBe('light');
    expect(screen.getByTestId('theme-resolved')).toHaveTextContent('light');

    rerender(<ThemeProbe pref="dark" />);
    expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
    expect(screen.getByTestId('theme-resolved')).toHaveTextContent('dark');

    const spy = vi.spyOn(window, 'matchMedia').mockImplementation(
      (query: string) =>
        ({
          matches: true,
          media: query,
          onchange: null,
          addListener: vi.fn(),
          removeListener: vi.fn(),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          dispatchEvent: vi.fn(),
        }) as unknown as MediaQueryList,
    );
    rerender(<ThemeProbe pref="system" />);
    expect(document.documentElement.getAttribute('data-theme')).toBe('system');
    expect(screen.getByTestId('theme-resolved')).toHaveTextContent('dark');
    spy.mockRestore();
  });
});
