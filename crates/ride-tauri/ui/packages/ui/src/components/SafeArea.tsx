import type { CSSProperties, ReactNode } from 'react';
import { cn } from '../lib/utils';

export interface SafeAreaMinimum {
  top?: string | number;
  right?: string | number;
  bottom?: string | number;
  left?: string | number;
}

export interface SafeAreaProps {
  top?: boolean;
  right?: boolean;
  bottom?: boolean;
  left?: boolean;
  minimum?: SafeAreaMinimum;
  bottomInset?: 'none' | 'keyboard';
  className?: string;
  style?: CSSProperties;
  children?: ReactNode;
}

function normalizeMinimum(value: string | number | undefined): string {
  if (value === undefined) return '0px';
  return typeof value === 'number' ? `${value}px` : value;
}

/**
 * Flutter-style safe-area container with CSS-only consumption.
 *
 * The outer node pads enabled edges by max(minimum, remaining inset) and
 * the inner display:contents node zeroes the consumed --inset-* variables
 * (plus --keyboard-height when bottomInset="keyboard") for the subtree, so
 * nested SafeAreas never stack a second copy of the system inset.
 * Keyboard avoidance is explicit: default 'none' consumes only the bottom
 * system inset; 'keyboard' additionally folds --keyboard-height into the
 * bottom padding plus a breathing gap above the keyboard that grows with
 * the minimum bottom (zero while the keyboard is closed, so closed-state
 * spacing is unchanged). The keyboard outer node transitions its bottom
 * padding for settle-time jumps, but ui.css disables that transition
 * while the root carries data-keyboard-animating so per-frame host
 * updates are followed 1:1 with no chase lag.
 */
export function SafeArea({
  top = true,
  right = true,
  bottom = true,
  left = true,
  minimum,
  bottomInset = 'none',
  className,
  style,
  children,
}: SafeAreaProps) {
  const withKeyboard = bottom && bottomInset === 'keyboard';
  const paddingStyle: CSSProperties = {
    ...(top && { paddingTop: `max(${normalizeMinimum(minimum?.top)}, var(--inset-top))` }),
    ...(right && {
      paddingRight: `max(${normalizeMinimum(minimum?.right)}, var(--inset-right))`,
    }),
    ...(bottom && {
      paddingBottom: withKeyboard
        ? `max(${normalizeMinimum(minimum?.bottom)}, calc(var(--inset-bottom) + var(--keyboard-height) + min(var(--keyboard-height), ${normalizeMinimum(minimum?.bottom)})))`
        : `max(${normalizeMinimum(minimum?.bottom)}, var(--inset-bottom))`,
    }),
    ...(left && { paddingLeft: `max(${normalizeMinimum(minimum?.left)}, var(--inset-left))` }),
  };
  const consumedStyle = {
    ...(top && { '--inset-top': '0px' }),
    ...(right && { '--inset-right': '0px' }),
    ...(bottom && { '--inset-bottom': '0px' }),
    ...(left && { '--inset-left': '0px' }),
    ...(withKeyboard && { '--keyboard-height': '0px' }),
    display: 'contents',
  } as CSSProperties;

  return (
    <div
      data-slot="safe-area"
      className={cn(withKeyboard && 'ride-safe-area-keyboard', className)}
      style={{ ...paddingStyle, ...style }}
    >
      <div data-slot="safe-area-inner" style={consumedStyle}>
        {children}
      </div>
    </div>
  );
}
