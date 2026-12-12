import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { Check } from 'lucide-react';
import * as m from 'motion/react-m';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { cn } from '../lib/utils';

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  icon?: ReactNode;
  disabled?: boolean;
}

export interface SegmentedProps<T extends string> {
  value: T;
  onValueChange: (value: T) => void;
  options: SegmentedOption<T>[];
  ariaLabel: string;
  showSelectedCheck?: boolean;
  className?: string;
}

export interface SlidingPillRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export function useSlidingPill<T extends string>(value: T, deps: ReadonlyArray<unknown>) {
  const reduced = usePrefersReducedMotion();
  const containerRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef(new Map<string, HTMLButtonElement>());
  const [pill, setPill] = useState<SlidingPillRect | null>(null);

  useLayoutEffect(() => {
    const measure = () => {
      const el = itemRefs.current.get(value);
      if (!el) return;
      const next = { x: el.offsetLeft, y: el.offsetTop, w: el.offsetWidth, h: el.offsetHeight };
      setPill((prev) =>
        prev && prev.x === next.x && prev.y === next.y && prev.w === next.w && prev.h === next.h
          ? prev
          : next,
      );
    };
    measure();
    if (typeof ResizeObserver === 'undefined' || !containerRef.current) return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(containerRef.current);
    return () => observer.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value, ...deps]);

  const refFor =
    (optionValue: T) =>
    (el: HTMLButtonElement | null): void => {
      if (el) itemRefs.current.set(optionValue, el);
      else itemRefs.current.delete(optionValue);
    };

  return { containerRef, pill, refFor, reduced };
}

export function SlidingPill({
  pill,
  reduced,
  className,
}: {
  pill: SlidingPillRect;
  reduced: boolean;
  className?: string;
}) {
  return (
    <m.div
      aria-hidden="true"
      initial={{ x: pill.x, y: pill.y, width: pill.w, height: pill.h, opacity: 0 }}
      animate={{ x: pill.x, y: pill.y, width: pill.w, height: pill.h, opacity: 1 }}
      transition={{ duration: reduced ? 0 : 0.22, ease: [0.23, 1, 0.32, 1] }}
      className={cn('absolute top-0 left-0', className)}
    />
  );
}

export function Segmented<T extends string>({
  value,
  onValueChange,
  options,
  ariaLabel,
  showSelectedCheck = false,
  className,
}: SegmentedProps<T>) {
  const { containerRef, pill, refFor, reduced } = useSlidingPill(value, [options]);

  return (
    <div
      ref={containerRef}
      role="radiogroup"
      aria-label={ariaLabel}
      data-slot="segmented"
      className={cn(
        'relative inline-flex max-w-full flex-wrap items-center gap-1 rounded-full bg-foreground/[0.04] p-0 dark:bg-white/[0.05] [backdrop-filter:var(--glass-backdrop-subtle,blur(22px)_saturate(150%))] [-webkit-backdrop-filter:var(--glass-backdrop-subtle,blur(22px)_saturate(150%))]',
        className,
      )}
    >
      {pill && (
        <SlidingPill
          pill={pill}
          reduced={reduced}
          className="rounded-full bg-primary/15 dark:bg-primary/25"
        />
      )}
      {options.map((opt) => {
        const selected = opt.value === value;
        return (
          <button
            key={opt.value}
            ref={refFor(opt.value)}
            type="button"
            role="radio"
            aria-checked={selected}
            data-selected={selected ? 'true' : 'false'}
            disabled={opt.disabled}
            onClick={() => onValueChange(opt.value)}
            className={cn(
              'ride-pressable relative z-10 inline-flex h-8 min-w-11 items-center justify-center gap-1.5 rounded-full px-3 text-xs font-medium whitespace-nowrap outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-55',
              selected ? 'text-primary' : 'text-muted-foreground',
            )}
          >
            {selected && showSelectedCheck ? (
              <Check size={14} strokeWidth={2} aria-hidden="true" />
            ) : opt.icon ? (
              <span aria-hidden="true" className="inline-flex">
                {opt.icon}
              </span>
            ) : null}
            <span>{opt.label}</span>
          </button>
        );
      })}
    </div>
  );
}
