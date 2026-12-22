import { useEffect, useState } from 'react';
import { cn } from '@ride/ui';
import type { BadgeTone, SlotBadge } from '../shared/types';

export function formatElapsedMs(ms: number): string {
  if (ms < 1000) return `${Math.max(1, Math.round(ms))}ms`;
  const tenths = Math.round(ms / 100);
  if (tenths < 600) return `${(tenths / 10).toFixed(1)}s`;
  const totalSecs = Math.floor(ms / 1000);
  const mins = Math.floor(totalSecs / 60);
  const rem = totalSecs % 60;
  return `${mins}m ${rem}s`;
}

function toneClass(tone: BadgeTone): string {
  switch (tone) {
    case 'Accent':
      return 'text-primary';
    case 'Success':
      return 'text-emerald-600 dark:text-emerald-400';
    case 'Warning':
      return 'text-amber-600 dark:text-amber-400';
    case 'Error':
      return 'text-destructive';
    default:
      return 'text-muted-foreground';
  }
}

function LiveCounter({ sinceMs, tone }: { sinceMs: number; tone: BadgeTone }) {
  const [, setTick] = useState(0);

  useEffect(() => {
    const timer = setInterval(() => setTick((t) => t + 1), 100);
    return () => clearInterval(timer);
  }, [sinceMs]);

  const ms = Date.now() - sinceMs;
  if (ms <= 0) return null;

  return (
    <span className={cn('shrink-0 text-[11.5px] tabular-nums', toneClass(tone))}>
      {formatElapsedMs(ms)}
    </span>
  );
}

export function SlotBadges({
  badges,
  className,
}: {
  badges?: SlotBadge[] | null;
  className?: string;
}) {
  if (!badges || badges.length === 0) return null;
  return (
    <span className={cn('inline-flex items-center gap-1.5', className)}>
      {badges.map((badge, idx) => {
        if (badge.live_since_ms != null) {
          return <LiveCounter key={`live-${idx}`} sinceMs={badge.live_since_ms} tone={badge.tone} />;
        }
        if (!badge.text) return null;
        return (
          <span
            key={`txt-${idx}`}
            className={cn('shrink-0 text-[11.5px] tabular-nums', toneClass(badge.tone))}
          >
            {badge.text}
          </span>
        );
      })}
    </span>
  );
}
