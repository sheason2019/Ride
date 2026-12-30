import { useEffect, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import * as m from 'motion/react-m';
import { cn } from '../lib/utils';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { VIEW_SWITCH_TRANSITION } from '../lib/motion';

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
  const enterMs = VIEW_SWITCH_TRANSITION.enter.duration * 1000;
  const exitMs = VIEW_SWITCH_TRANSITION.exitTransition.duration * 1000;

  const layerRef = useRef<HTMLDivElement | null>(null);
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

  // WebKit/WKWebView can throttle RAF or drop WAAPI `onfinish` when a hidden
  // layer reveals while the window is backgrounded/occluded (e.g. during a
  // page reload), stranding an active layer at opacity: 0. Flush any stalled
  // animations once the enter window elapses and when returning to foreground.
  useEffect(() => {
    if (!isShown || typeof document === 'undefined' || typeof window === 'undefined') {
      return undefined;
    }
    const settleDelayMs = (reduced ? 0 : enterMs) + 120;
    const enterDeadline = Date.now() + settleDelayMs;
    const ensureSettled = () => {
      const el = layerRef.current;
      if (!el) return;
      for (const anim of el.getAnimations?.() ?? []) {
        if (anim.playState !== 'finished') {
          try {
            anim.finish();
          } catch {
            anim.cancel();
          }
        }
      }
      const inlineOpacity = el.style.opacity;
      const parsed = inlineOpacity === '' ? 1 : Number(inlineOpacity);
      if (!Number.isFinite(parsed) || parsed < 0.99) {
        el.style.opacity = '1';
        el.style.transform = 'none';
      }
      void el.offsetHeight;
    };
    const timerId = setTimeout(ensureSettled, settleDelayMs);
    const onForeground = () => {
      if (document.visibilityState === 'visible' && Date.now() >= enterDeadline) {
        ensureSettled();
      }
    };
    document.addEventListener('visibilitychange', onForeground);
    window.addEventListener('focus', onForeground);
    return () => {
      clearTimeout(timerId);
      document.removeEventListener('visibilitychange', onForeground);
      window.removeEventListener('focus', onForeground);
    };
  }, [isShown, reduced, enterMs]);

  const inert = !isShown;

  return (
    <m.div
      ref={layerRef}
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
