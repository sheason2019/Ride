import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { useReducedMotion, type Transition } from 'motion/react';
import * as m from 'motion/react-m';
import { cn } from '../lib/utils';

export interface MorphDrawerTestIds {
  scrim?: string;
  panel?: string;
  trigger?: string;
  content?: string;
}

export interface MorphDrawerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  side?: 'left' | 'right';
  panelId: string;
  ariaLabel: string;
  triggerLabel: string;
  triggerIcon: ReactNode;
  triggerIndicator?: ReactNode;
  maxWidth?: number;
  defaultHeight?: number;
  testIds?: MorphDrawerTestIds;
  children: ReactNode;
}

const FAB_SIZE_PX = 48;
const TOP_EXPR =
  'calc(var(--ride-top-bar-offset, calc(var(--ride-chrome-top, 72px) - var(--ride-top-fab-size, 48px) - var(--ride-top-bar-pad, 12px))) + var(--inset-top, 0px))';
const TOP_LAYER_OPEN_SELECTOR = [
  '[data-slot="context-menu-content"][data-open]',
  '[data-slot="dropdown-menu-content"][data-open]',
  '[data-slot="popover-content"][data-open]',
  '[data-slot="select-content"][data-open]',
  '[data-slot="dialog-content"][data-open]',
].join(', ');

/**
 * Single-surface morphing drawer shared across the shell's top-left nav FAB
 * and L2 guest corner drawers (such as the top-right Agent drawer).
 *
 * One resident fixed container IS the 48px FAB when closed and the drawer
 * panel when open: a critically damped spring animates its width/height in
 * place while the trigger icon and fixed-width content cross-fade.
 */
export function MorphDrawer({
  open,
  onOpenChange,
  side = 'left',
  panelId,
  ariaLabel,
  triggerLabel,
  triggerIcon,
  triggerIndicator,
  maxWidth = 308,
  defaultHeight = 363,
  testIds,
  children,
}: MorphDrawerProps) {
  const reducedMotion = Boolean(useReducedMotion());
  const contentRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const wasOpenRef = useRef(false);
  const suppressScrimClickRef = useRef(false);

  const close = useCallback(() => onOpenChange(false), [onOpenChange]);
  const handleScrimClick = useCallback(() => {
    if (suppressScrimClickRef.current || document.querySelector(TOP_LAYER_OPEN_SELECTOR)) {
      suppressScrimClickRef.current = false;
      return;
    }
    close();
  }, [close]);

  useEffect(() => {
    if (!open) {
      suppressScrimClickRef.current = false;
      return;
    }
    let clearTimer: ReturnType<typeof setTimeout> | undefined;
    const onPointerOrMouseDown = (e: Event) => {
      if (document.querySelector(TOP_LAYER_OPEN_SELECTOR)) {
        suppressScrimClickRef.current = true;
      } else if (e.type === 'pointerdown') {
        suppressScrimClickRef.current = false;
      }
    };
    const onClickCapture = () => {
      if (document.querySelector(TOP_LAYER_OPEN_SELECTOR)) {
        suppressScrimClickRef.current = true;
      }
    };
    const onPressEndCapture = () => {
      if (!suppressScrimClickRef.current) return;
      if (clearTimer !== undefined) clearTimeout(clearTimer);
      clearTimer = setTimeout(() => {
        suppressScrimClickRef.current = false;
      }, 0);
    };
    window.addEventListener('pointerdown', onPointerOrMouseDown, true);
    window.addEventListener('mousedown', onPointerOrMouseDown, true);
    window.addEventListener('click', onClickCapture, true);
    window.addEventListener('pointerup', onPressEndCapture, true);
    window.addEventListener('mouseup', onPressEndCapture, true);
    window.addEventListener('pointercancel', onPressEndCapture, true);
    return () => {
      if (clearTimer !== undefined) clearTimeout(clearTimer);
      window.removeEventListener('pointerdown', onPointerOrMouseDown, true);
      window.removeEventListener('mousedown', onPointerOrMouseDown, true);
      window.removeEventListener('click', onClickCapture, true);
      window.removeEventListener('pointerup', onPressEndCapture, true);
      window.removeEventListener('mouseup', onPressEndCapture, true);
      window.removeEventListener('pointercancel', onPressEndCapture, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented) {
        e.preventDefault();
        close();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [open, close]);

  const [panelSize, setPanelSize] = useState({
    width: maxWidth,
    height: defaultHeight,
  });
  useLayoutEffect(() => {
    const computeWidth = () => {
      const cs = getComputedStyle(document.documentElement);
      const inset = (name: string) => {
        const v = parseFloat(cs.getPropertyValue(name));
        return Number.isFinite(v) ? v : 0;
      };
      return Math.max(
        FAB_SIZE_PX,
        Math.min(maxWidth, window.innerWidth - 24 - inset('--inset-left') - inset('--inset-right')),
      );
    };
    const measure = () => {
      const width = computeWidth();
      const height = contentRef.current?.offsetHeight ?? 0;
      setPanelSize((prev) => {
        const next = {
          width,
          height: height > 0 ? height : prev.height,
        };
        return prev.width === next.width && prev.height === next.height ? prev : next;
      });
    };
    measure();
    window.addEventListener('resize', measure);
    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver !== 'undefined' && contentRef.current) {
      observer = new ResizeObserver(measure);
      observer.observe(contentRef.current);
    }
    return () => {
      window.removeEventListener('resize', measure);
      observer?.disconnect();
    };
  }, [maxWidth, open]);

  const [contentGone, setContentGone] = useState(!open);
  const [prevOpen, setPrevOpen] = useState(open);
  if (prevOpen !== open) {
    setPrevOpen(open);
    if (open) setContentGone(false);
  }
  useEffect(() => {
    if (open) return;
    const id = setTimeout(() => setContentGone(true), reducedMotion ? 90 : 180);
    return () => clearTimeout(id);
  }, [open, reducedMotion]);

  useEffect(() => {
    // preventScroll is load-bearing: the panel is overflow-hidden, so a
    // plain focus() scrolls the panel itself to reveal the button, making the
    // content visibly slide during the morph.
    if (open) {
      wasOpenRef.current = true;
      (
        contentRef.current?.querySelector<HTMLElement>('[data-drawer-initial-focus]') ??
        contentRef.current?.querySelector<HTMLElement>('button, [href], input')
      )?.focus({ preventScroll: true });
    } else if (wasOpenRef.current) {
      wasOpenRef.current = false;
      triggerRef.current?.focus({ preventScroll: true });
    }
  }, [open]);

  const onPanelKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'Tab') return;
    const panel = contentRef.current;
    if (!panel) return;
    const focusables = [
      ...panel.querySelectorAll<HTMLElement>(
        'button:not([disabled]), [href], input:not([disabled]), [tabindex]:not([tabindex="-1"])',
      ),
    ].filter((el) => !el.closest('[inert]'));
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  const morphTransition: Transition = reducedMotion
    ? { duration: 0.08 }
    : { type: 'spring', stiffness: 480, damping: 42, mass: 0.8 };
  const containerAnimate = {
    width: open ? panelSize.width : FAB_SIZE_PX,
    height: open ? panelSize.height : FAB_SIZE_PX,
  };
  const contentAnimate = {
    opacity: open ? 1 : 0,
    transition: {
      duration: reducedMotion ? 0.08 : 0.14,
      delay: !open || reducedMotion ? 0 : 0.16,
    } satisfies Transition,
  };
  const triggerAnimate = {
    opacity: open ? 0 : 1,
    transition: {
      duration: 0.08,
      delay: !open && !reducedMotion ? 0.1 : 0,
    } satisfies Transition,
  };
  const scrimTransition: Transition = { duration: reducedMotion ? 0.08 : 0.16 };
  const contentVisibility = contentGone && !open ? 'hidden' : 'visible';
  const anchorClass = side === 'right' ? 'right-0' : 'left-0';

  return (
    <>
      <m.div
        data-slot="morph-drawer-scrim"
        data-state={open ? 'open' : 'closed'}
        data-testid={testIds?.scrim}
        aria-hidden="true"
        initial={false}
        animate={{ opacity: open ? 1 : 0 }}
        transition={scrimTransition}
        onClick={handleScrimClick}
        className={cn(
          'glass-scrim fixed -inset-6 z-40',
          open ? 'pointer-events-auto' : 'pointer-events-none',
        )}
        style={{ visibility: contentVisibility, willChange: 'opacity' }}
      />

      <m.div
        data-slot="morph-drawer-panel"
        data-state={open ? 'open' : 'closed'}
        data-testid={testIds?.panel}
        data-reduced-motion={reducedMotion ? 'true' : 'false'}
        initial={false}
        animate={containerAnimate}
        transition={morphTransition}
        onKeyDown={onPanelKeyDown}
        className={cn(
          'glass-pane-overlay pointer-events-auto fixed overflow-hidden text-foreground',
          open ? 'z-50' : 'z-30',
        )}
        style={{
          top: TOP_EXPR,
          ...(side === 'right'
            ? { right: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-right, 0px))' }
            : { left: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-left, 0px))' }),
          borderRadius: '24px',
          contain: 'layout style',
          willChange: 'width, height',
        }}
      >
        <m.button
          ref={triggerRef}
          type="button"
          initial={false}
          animate={triggerAnimate}
          inert={open || undefined}
          aria-hidden={open || undefined}
          data-testid={testIds?.trigger}
          aria-expanded={open}
          aria-haspopup="dialog"
          aria-controls={panelId}
          aria-label={triggerLabel}
          title={triggerLabel}
          onClick={() => onOpenChange(true)}
          className={cn(
            'absolute top-0 inline-flex h-[var(--ride-top-fab-size,48px)] w-[var(--ride-top-fab-size,48px)] cursor-pointer items-center justify-center rounded-full text-foreground outline-none select-none focus-visible:ring-[3px] focus-visible:ring-ring/40',
            anchorClass,
          )}
          style={{ willChange: 'opacity' }}
        >
          <span aria-hidden="true" className="inline-flex items-center justify-center">
            {triggerIcon}
          </span>
          {triggerIndicator}
        </m.button>

        <m.div
          ref={contentRef}
          id={panelId}
          role="dialog"
          aria-modal="true"
          aria-label={ariaLabel}
          aria-hidden={!open || undefined}
          inert={!open || undefined}
          data-testid={testIds?.content}
          initial={false}
          animate={contentAnimate}
          className={cn(
            'absolute top-0 flex flex-col gap-3 overflow-x-hidden overflow-y-auto overscroll-contain p-3',
            anchorClass,
          )}
          style={{
            width: panelSize.width,
            maxHeight: `calc(100dvh - (${TOP_EXPR}) - var(--ride-top-bar-pad, 12px))`,
            visibility: contentVisibility,
            pointerEvents: open ? 'auto' : 'none',
            transform: 'none',
            willChange: 'opacity',
          }}
        >
          {children}
        </m.div>
      </m.div>
    </>
  );
}
