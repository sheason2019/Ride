import { readFileSync } from 'node:fs';
import path from 'node:path';
import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { SafeArea } from '@ride/ui';

// jsdom has no layout engine, so these assert the rendered contract:
// padding expressions on the outer node and zeroed remaining-inset
// variables on the inner display:contents node. display:contents custom
// property inheritance itself was verified on a real Android 17 WebView
// (Chrome 158): descendants of a contents node read the zeroed values.

function renderSafeArea(ui: Parameters<typeof render>[0]) {
  const { container } = render(ui);
  return {
    outer: container.querySelector('[data-slot="safe-area"]') as HTMLElement,
    inner: container.querySelector('[data-slot="safe-area-inner"]') as HTMLElement,
  };
}

describe('SafeArea', () => {
  it('pads all four edges by the remaining inset by default and zeroes them for children', () => {
    const { outer, inner } = renderSafeArea(
      <SafeArea>
        <span>content</span>
      </SafeArea>,
    );
    expect(screen.getByText('content')).toBeInTheDocument();
    expect(outer.style.paddingTop).toBe('max(0px, var(--inset-top))');
    expect(outer.style.paddingRight).toBe('max(0px, var(--inset-right))');
    expect(outer.style.paddingBottom).toBe('max(0px, var(--inset-bottom))');
    expect(outer.style.paddingLeft).toBe('max(0px, var(--inset-left))');
    expect(outer.className).not.toContain('ride-safe-area-keyboard');
    expect(inner.style.display).toBe('contents');
    expect(inner.style.getPropertyValue('--inset-top')).toBe('0px');
    expect(inner.style.getPropertyValue('--inset-right')).toBe('0px');
    expect(inner.style.getPropertyValue('--inset-bottom')).toBe('0px');
    expect(inner.style.getPropertyValue('--inset-left')).toBe('0px');
    expect(inner.style.getPropertyValue('--keyboard-height')).toBe('');
  });

  it('leaves disabled edges unpadded and unconsumed', () => {
    const { outer, inner } = renderSafeArea(
      <SafeArea top={false} left={false}>
        <span>content</span>
      </SafeArea>,
    );
    expect(outer.style.paddingTop).toBe('');
    expect(outer.style.paddingLeft).toBe('');
    expect(outer.style.paddingRight).toBe('max(0px, var(--inset-right))');
    expect(outer.style.paddingBottom).toBe('max(0px, var(--inset-bottom))');
    expect(inner.style.getPropertyValue('--inset-top')).toBe('');
    expect(inner.style.getPropertyValue('--inset-left')).toBe('');
    expect(inner.style.getPropertyValue('--inset-right')).toBe('0px');
    expect(inner.style.getPropertyValue('--inset-bottom')).toBe('0px');
  });

  it('normalizes numeric minimums to px and keeps string minimums verbatim', () => {
    const { outer } = renderSafeArea(
      <SafeArea minimum={{ top: 12, bottom: '1rem', left: 'calc(4.5rem + 10px)' }}>
        <span>content</span>
      </SafeArea>,
    );
    expect(outer.style.paddingTop).toBe('max(12px, var(--inset-top))');
    expect(outer.style.paddingBottom).toBe('max(1rem, var(--inset-bottom))');
    expect(outer.style.paddingLeft).toBe('max(calc(4.5rem + 10px), var(--inset-left))');
    expect(outer.style.paddingRight).toBe('max(0px, var(--inset-right))');
  });

  it('folds keyboard height into the bottom edge only when bottomInset is keyboard', () => {
    const { outer, inner } = renderSafeArea(
      <SafeArea top={false} right={false} left={false} bottomInset="keyboard" minimum={{ bottom: 12 }}>
        <span>content</span>
      </SafeArea>,
    );
    // The minimum doubles as the breathing gap above the keyboard: it is
    // capped by the live keyboard height, so the gap is 0 while closed
    // and a full minimum once the keyboard is up — the composer never
    // sits flush against the keyboard's top edge.
    expect(outer.style.paddingBottom).toBe(
      'max(12px, calc(var(--inset-bottom) + var(--keyboard-height) + min(var(--keyboard-height), 12px)))',
    );
    // Guests only receive insets at settle, so the dock glides via the
    // padding transition class instead of teleporting.
    expect(outer.className).toContain('ride-safe-area-keyboard');
    expect(inner.style.getPropertyValue('--inset-bottom')).toBe('0px');
    expect(inner.style.getPropertyValue('--keyboard-height')).toBe('0px');
    expect(inner.style.getPropertyValue('--inset-top')).toBe('');
  });

  it('does not consume the keyboard when the bottom edge is disabled', () => {
    const { outer, inner } = renderSafeArea(
      <SafeArea bottom={false} bottomInset="keyboard">
        <span>content</span>
      </SafeArea>,
    );
    expect(outer.style.paddingBottom).toBe('');
    expect(inner.style.getPropertyValue('--inset-bottom')).toBe('');
    expect(inner.style.getPropertyValue('--keyboard-height')).toBe('');
  });

  it('keeps nested SafeArea on the zeroed remaining inset so padding never stacks', () => {
    const { container } = render(
      <SafeArea minimum={{ bottom: 8 }}>
        <SafeArea minimum={{ bottom: 8 }}>
          <span>content</span>
        </SafeArea>
      </SafeArea>,
    );
    const layers = container.querySelectorAll('[data-slot="safe-area"]');
    const inners = container.querySelectorAll('[data-slot="safe-area-inner"]');
    expect(layers).toHaveLength(2);
    expect(inners).toHaveLength(2);
    // The inner layer still reads the remaining variables; the outer
    // layer's contents node zeroes them, so at runtime only minimum remains.
    expect((layers[1] as HTMLElement).style.paddingBottom).toBe(
      'max(8px, var(--inset-bottom))',
    );
    expect((inners[0] as HTMLElement).style.getPropertyValue('--inset-bottom')).toBe('0px');
    expect((inners[1] as HTMLElement).style.getPropertyValue('--inset-bottom')).toBe('0px');
  });

  it('keeps dialog, sheet, and toast inset math in the ui.css contract classes', () => {
    const css = readFileSync(
      path.resolve(import.meta.dirname, '../../../../packages/ui/src/styles/ui.css'),
      'utf8',
    );
    const block = (selector: string) => {
      const match = new RegExp(`${selector} \\{([^}]*)\\}`).exec(css);
      return match?.[1] ?? '';
    };
    expect(block('.ride-dialog-viewport')).toContain('--keyboard-height');
    expect(block('.ride-sheet-bottom-bounds')).toContain('--keyboard-height');
    // Side sheets gained keyboard avoidance in this migration.
    expect(block('.ride-sheet-left-bounds')).toContain('--keyboard-height');
    expect(block('.ride-sheet-right-bounds')).toContain('--keyboard-height');
    expect(block('.ride-toast-viewport')).toContain('--inset-top');
    expect(block('.ride-safe-area-keyboard')).toContain('transition: padding-bottom');
    // While the host forwards per-frame IME heights the dock must follow
    // 1:1 — a live transition would chase every frame and feel laggy.
    const animatingGate = css.indexOf('[data-keyboard-animating]');
    expect(animatingGate).toBeGreaterThanOrEqual(0);
    expect(css.slice(animatingGate, animatingGate + 120)).toContain('transition: none');
    expect(css).toContain('prefers-reduced-motion');
  });

  it('disables native WebView overlay scrollbars that CSS cannot reach', () => {
    // Device WebView (Chrome 158) reports CSS.supports('scrollbar-width',
    // 'none') === false, so the tokens ::-webkit-scrollbar rules are the
    // only CSS layer — they zero classic-bar layout (verified on device)
    // but cannot stop the native Android overlay paint over content
    // edges. The View-level flags are the remaining switch.
    const supportSource = readFileSync(
      path.resolve(
        import.meta.dirname,
        '../../../../../gen/android/app/src/main/java/com/ride/app/RideWebViewSupport.kt',
      ),
      'utf8',
    );
    expect(supportSource).toContain('target.isVerticalScrollBarEnabled = false');
    expect(supportSource).toContain('target.isHorizontalScrollBarEnabled = false');
  });

  it('forwards className and style to the outer node', () => {
    const { outer } = renderSafeArea(
      <SafeArea className="shell-chrome" style={{ paddingTop: '4px' }}>
        <span>content</span>
      </SafeArea>,
    );
    expect(outer.className).toBe('shell-chrome');
    expect(outer.style.paddingTop).toBe('4px');
  });
});
