import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cn } from '../lib/utils';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';

export type TopFabShape = 'round' | 'capsule';

export interface TopFabProps extends Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'children'> {
  /** Accessible name; required so a bare icon FAB is never anonymous. */
  label: string;
  shape?: TopFabShape;
  /** False renders a display-only capsule (the context title) instead of a button. */
  interactive?: boolean;
  children: ReactNode;
}

/**
 * One material for every top-bar FAB — round triggers/actions, MorphDrawer
 * corner chrome, and the center title capsule alike — using glass-pane-overlay
 * so scrolling prose behind the floating bar stays legible and never bleeds through.
 */
export function TopFab({
  label,
  shape = 'round',
  interactive = true,
  className,
  children,
  ...props
}: TopFabProps) {
  const reducedMotion = usePrefersReducedMotion();
  const classes = cn(
    'pointer-events-auto inline-flex h-[var(--ride-top-fab-size,48px)] shrink-0 items-center justify-center outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
    interactive && !reducedMotion && 'ride-pressable',
    shape === 'round'
      ? 'w-[var(--ride-top-fab-size,48px)] rounded-full text-lg [&_svg]:pointer-events-none'
      : 'min-w-0 max-w-full rounded-full px-4 text-sm font-medium [&_svg]:pointer-events-none [&_svg]:shrink-0',
    'glass-pane-overlay text-foreground',
    interactive
      ? 'select-none cursor-pointer disabled:pointer-events-none disabled:opacity-55'
      : 'select-text cursor-text',
    className,
  );

  if (!interactive) {
    return (
      <span
        title={props.title ?? label}
        data-slot="top-fab"
        data-shape={shape}
        data-testid={(props as Record<string, unknown>)['data-testid'] as string | undefined}
        className={classes}
      >
        {children}
      </span>
    );
  }

  return (
    <BaseButton
      aria-label={label}
      title={props.title ?? label}
      data-slot="top-fab"
      data-shape={shape}
      className={classes}
      {...props}
    >
      {children}
    </BaseButton>
  );
}
