import { useEffect, useState } from 'react';

export type Breakpoint = 'compact' | 'medium' | 'expanded' | 'large' | 'extra-large';

export function classifyBreakpoint(width: number): Breakpoint {
  if (width < 600) return 'compact';
  if (width < 840) return 'medium';
  if (width < 1200) return 'expanded';
  if (width < 1600) return 'large';
  return 'extra-large';
}

export function isExpandedClass(bp: Breakpoint): boolean {
  return bp === 'expanded' || bp === 'large' || bp === 'extra-large';
}

export function useBreakpoint(): Breakpoint {
  const [bp, setBp] = useState<Breakpoint>(() =>
    classifyBreakpoint(typeof window !== 'undefined' ? window.innerWidth : 1280),
  );

  useEffect(() => {
    if (typeof window === 'undefined') return;
    const onResize = () => setBp(classifyBreakpoint(window.innerWidth));
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  return bp;
}
