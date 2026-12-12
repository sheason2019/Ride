import { useEffect, useState, type CSSProperties, type ReactNode } from 'react';
import * as m from 'motion/react-m';
import { cn, usePrefersReducedMotion, VIEW_SWITCH_TRANSITION } from '@ride/ui';

export interface ViewLayerProps {
  /** Logical active page: drives tab-order/a11y state and stacking. */
  active: boolean;
  /**
   * Visual shown state; defaults to `active`. L2 slots pass
   * `active && loaded` so a cold iframe never fades in as an empty shell,
   * while `active` still gates inert/aria state on its own below.
   */
  shown?: boolean;
  testId?: string;
  className?: string;
  style?: CSSProperties;
  children: ReactNode;
}

/**
 * Resident page layer for keep-alive surfaces (Tier-2 screens and L2 guest
 * slots). The layer never unmounts while its owner is resident — only its
 * compositor state changes — so switching pages cannot remount (and reload)
 * a guest iframe underneath. Inactive layers lose hit-testing, focus, and
 * screen-reader exposure immediately; they leave the layout's paint order
 * (`visibility: hidden`) only after the exit leg settles. Under
 * `prefers-reduced-motion` both legs are instant.
 */
export function ViewLayer({ active, shown, testId, className, style, children }: ViewLayerProps) {
  const reduced = usePrefersReducedMotion();
  const isShown = shown ?? active;
  const exitMs = VIEW_SWITCH_TRANSITION.exitTransition.duration * 1000;

  const [gone, setGone] = useState(!isShown);

  // Commit-phase transitions only: a discarded render must never be able
  // to lose the "clear gone on show" update and strand an active layer at
  // visibility:hidden (the render-phase pattern could do exactly that).
  useEffect(() => {
    if (isShown) {
      setGone(false);
      return undefined;
    }
    if (reduced) {
      setGone(true);
      return undefined;
    }
    const id = setTimeout(() => setGone(true), exitMs + 30);
    return () => clearTimeout(id);
  }, [isShown, reduced, exitMs]);

  const inert = !isShown;

  return (
    <m.div
      data-testid={testId}
      data-view-active={active || undefined}
      data-view-shown={isShown || undefined}
      initial={false}
      animate={
        isShown
          ? {
              opacity: 1,
              scale: 1,
              transition: reduced ? { duration: 0 } : VIEW_SWITCH_TRANSITION.enter,
            }
          : {
              opacity: 0,
              scale: VIEW_SWITCH_TRANSITION.initial.scale,
              transition: reduced ? { duration: 0 } : VIEW_SWITCH_TRANSITION.exitTransition,
            }
      }
      aria-hidden={inert || undefined}
      inert={inert || undefined}
      onAnimationComplete={() => {
        // Motion scale legs fire no transitionend; let inset hosts
        // re-sync against the settled layout rect.
        window.dispatchEvent(new Event('ride:layout-rect-settled'));
      }}
      className={cn('absolute inset-0 flex flex-col overflow-hidden', className)}
      style={{
        ...style,
        zIndex: active ? 10 : 0,
        visibility: isShown || !gone ? 'visible' : 'hidden',
        pointerEvents: isShown ? undefined : 'none',
        willChange: 'opacity, transform',
      }}
    >
      {children}
    </m.div>
  );
}
