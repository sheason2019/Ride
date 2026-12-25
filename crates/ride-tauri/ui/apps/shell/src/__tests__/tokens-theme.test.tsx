import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import { SEED_COLOR } from '@ride/tokens';
import { useTheme } from '../state/useTheme';

function ThemeProbe({ pref }: { pref: 'system' | 'light' | 'dark' }) {
  const state = useTheme(pref);
  return <div data-testid="theme-resolved">{state.resolved}</div>;
}

describe('M3 tokens & theme switching', () => {
  it('locks #2563EB seed and defines light/dark tokens in tokens.css', () => {
    const tokensDir = path.resolve(import.meta.dirname, '../../../../packages/tokens/src');
    const css = fs.readFileSync(path.join(tokensDir, 'tokens.css'), 'utf8');
    expect(SEED_COLOR).toBe('#2563EB');
    expect(css).toContain('--primary: #2563eb');
    expect(css).toContain('--primary: #60a5fa');
    expect(css).toContain('--md-sys-color-primary: #004AC6');
    expect(css).toContain('--md-sys-color-primary: #b4c5ff');
    expect(css).toContain('--ride-semantic-success: #1B6B3A');
    expect(css).toContain('--ride-semantic-success: #7FD9A1');
    expect(css).toContain('--foreground: #eef2fb');
    expect(css).toContain('--muted-foreground: #b8c2d8');
    expect(css).toContain('--font-mono:');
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
