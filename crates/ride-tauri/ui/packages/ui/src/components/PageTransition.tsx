import type { ReactNode } from 'react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { DRILL_DOWN_TRANSITION, VIEW_SWITCH_TRANSITION } from '../motion';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { cn } from '../lib/utils';

export interface PageTransitionProps {
  transitionKey: string;
  children: ReactNode;
  className?: string;
  variant?: 'view' | 'drill';
}

/**
 * Bundle-agnostic keyed view swap that never lets the host scroll
 * container breathe between legs. `view` cross-fades with popLayout:
 * the entering page mounts immediately — defining the container's
 * scroll height from the first frame — while the exiting page is
 * popped out of flow as an absolute overlay. The old wait mode left
 * an empty gap between legs where scrollHeight collapsed mid-flight,
 * snapping scrollTop to the new clamp (and toggling any classic
 * scrollbar) a beat after the click. `drill` (expand/collapse
 * disclosures inside lists) animates height with sync mounting: the
 * entering side grows from 0 as the exiting side shrinks to 0, so
 * siblings glide instead of jumping when the exit leg completes.
 * `prefers-reduced-motion` collapses both legs to an instant swap.
 * Mounts without an enter leg (`initial={false}` on the presence
 * boundary) so first paint never plays an empty-shell fade.
 */
export function PageTransition({
  transitionKey,
  children,
  className,
  variant = 'view',
}: PageTransitionProps) {
  const reduced = usePrefersReducedMotion();
  const drill = variant === 'drill';
  const enterTransition = reduced
    ? { duration: 0 }
    : drill
      ? DRILL_DOWN_TRANSITION.enter
      : VIEW_SWITCH_TRANSITION.enter;
  const exitTransition = reduced
    ? { duration: 0 }
    : drill
      ? DRILL_DOWN_TRANSITION.exit
      : VIEW_SWITCH_TRANSITION.exitTransition;

  return (
    <AnimatePresence mode={drill ? 'sync' : 'popLayout'} initial={false}>
      <m.div
        key={transitionKey}
        className={cn(drill && 'overflow-hidden', className)}
        style={{ willChange: 'opacity, transform' }}
        onAnimationComplete={() => {
          window.dispatchEvent(new Event('ride:layout-rect-settled'));
        }}
        initial={
          drill
            ? { opacity: 0, height: 0 }
            : reduced
              ? { opacity: 0 }
              : VIEW_SWITCH_TRANSITION.initial
        }
        animate={
          drill
            ? { opacity: 1, height: 'auto', transition: enterTransition }
            : reduced
              ? { opacity: 1, transition: enterTransition }
              : { ...VIEW_SWITCH_TRANSITION.animate, transition: enterTransition }
        }
        exit={
          drill
            ? { opacity: 0, height: 0, transition: exitTransition }
            : reduced
              ? { opacity: 0, transition: exitTransition }
              : { ...VIEW_SWITCH_TRANSITION.exit, transition: exitTransition }
        }
      >
        {children}
      </m.div>
    </AnimatePresence>
  );
}
