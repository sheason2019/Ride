import { useLayoutEffect, useRef, useState } from 'react';
import * as m from 'motion/react-m';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { cn } from '../lib/utils';

export interface SlidingPillRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export function useSlidingPill<T extends string>(value: T, measureKey?: string | number) {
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
  }, [value, measureKey]);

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
