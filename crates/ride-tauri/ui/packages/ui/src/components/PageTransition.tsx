import type { ReactNode, Ref } from 'react';
import { AnimatePresence, useIsPresent } from 'motion/react';
import * as m from 'motion/react-m';
import {
  DRILL_DOWN_TRANSITION,
  DRILL_SLIDE_VARIANTS,
  VIEW_SWITCH_TRANSITION,
} from '../lib/motion';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { cn } from '../lib/utils';

export interface PageTransitionProps {
  transitionKey: string;
  children: ReactNode;
  className?: string;
  variant?: 'view' | 'drill' | 'slide';
  direction?: number;
}

const REDUCED_SLIDE_VARIANTS = {
  initial: { opacity: 0 },
  animate: { opacity: 1, transition: { duration: 0 } },
  exit: { opacity: 0, transition: { duration: 0 } },
};

function PageTransitionLayer({
  ref,
  children,
  className,
  variant,
  direction,
  reduced,
}: {
  ref?: Ref<HTMLDivElement>;
  children: ReactNode;
  className?: string;
  variant: 'view' | 'drill' | 'slide';
  direction: number;
  reduced: boolean;
}) {
  const isPresent = useIsPresent();

  if (variant === 'slide') {
    return (
      <m.div
        ref={ref}
        custom={direction}
        variants={reduced ? REDUCED_SLIDE_VARIANTS : DRILL_SLIDE_VARIANTS}
        initial="initial"
        animate="animate"
        exit="exit"
        aria-hidden={!isPresent || undefined}
        inert={!isPresent || undefined}
        className={cn('absolute inset-0 flex flex-col overflow-hidden', className)}
        style={isPresent ? undefined : { pointerEvents: 'none' }}
      >
        {children}
      </m.div>
    );
  }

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

  const inertStyle = isPresent
    ? { willChange: 'opacity, transform' as const }
    : { willChange: 'opacity, transform' as const, pointerEvents: 'none' as const };

  return (
    <m.div
      ref={ref}
      aria-hidden={!isPresent || undefined}
      inert={!isPresent || undefined}
      className={cn(drill && 'overflow-hidden', className)}
      style={inertStyle}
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
  );
}

/**
 * Module-agnostic keyed view swap that never lets the host scroll
 * container breathe between legs. `view` cross-fades with popLayout:
 * the entering page mounts immediately — defining the container's
 * scroll height from the first frame — while the exiting page is
 * popped out of flow as an absolute overlay. `drill` (expand/collapse
 * disclosures inside lists) animates height with sync mounting: the
 * entering side grows from 0 as the exiting side shrinks to 0, so
 * siblings glide instead of jumping when the exit leg completes.
 * `slide` transitions full-viewport stacked pages horizontally using
 * `DRILL_SLIDE_VARIANTS` with push (`direction >= 0`) and pop
 * (`direction < 0`) directionality while keeping exiting layers inert.
 * `prefers-reduced-motion` collapses all legs to an instant swap.
 * Mounts without an enter leg (`initial={false}` on the presence
 * boundary) so first paint never plays an empty-shell fade.
 */
export function PageTransition({
  transitionKey,
  children,
  className,
  variant = 'view',
  direction = 1,
}: PageTransitionProps) {
  const reduced = usePrefersReducedMotion();
  const useSync = variant === 'drill' || variant === 'slide';

  return (
    <AnimatePresence
      mode={useSync ? 'sync' : 'popLayout'}
      initial={false}
      custom={variant === 'slide' ? direction : undefined}
    >
      <PageTransitionLayer
        key={transitionKey}
        variant={variant}
        direction={direction}
        reduced={reduced}
        className={className}
      >
        {children}
      </PageTransitionLayer>
    </AnimatePresence>
  );
}
