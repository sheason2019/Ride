import { Progress as BaseProgress } from '@base-ui/react/progress';
import { cn } from '../lib/utils';

export interface ProgressProps {
  value?: number | null;
  label?: string;
  className?: string;
}

export function Progress({ value = null, label, className }: ProgressProps) {
  const clamped = value == null ? null : Math.max(0, Math.min(100, value));
  return (
    <BaseProgress.Root
      data-slot="progress"
      value={clamped}
      aria-label={label ?? 'Progress'}
      className={cn('w-full', className)}
    >
      <BaseProgress.Track className="relative h-1.5 w-full overflow-hidden rounded-full bg-primary/18">
        {clamped == null ? (
          <div className="ride-progress-indeterminate h-full rounded-full bg-primary" />
        ) : (
          <BaseProgress.Indicator
            className="h-full rounded-full bg-primary transition-[width] duration-200"
            style={{ width: `${clamped}%` }}
          />
        )}
      </BaseProgress.Track>
    </BaseProgress.Root>
  );
}

export type LinearProgressProps = ProgressProps;

export function LinearProgress(props: LinearProgressProps) {
  return <Progress {...props} />;
}

export interface ProgressRingProps {
  size?: number;
  label?: string;
  className?: string;
}

export function ProgressRing({ size = 28, label = 'Loading', className }: ProgressRingProps) {
  return (
    <svg
      role="progressbar"
      aria-label={label}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      className={cn('ride-spinner text-primary', className)}
    >
      <circle cx="12" cy="12" r="9" stroke="currentColor" strokeOpacity="0.2" strokeWidth="2.5" />
      <path d="M12 3a9 9 0 0 1 9 9" stroke="currentColor" strokeWidth="2.5" strokeLinecap="round" />
    </svg>
  );
}
