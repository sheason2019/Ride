import { Progress as BaseProgress } from '@base-ui/react/progress';

export interface LinearProgressProps {
  value?: number | null;
  label?: string;
}

export function LinearProgress({ value = null, label }: LinearProgressProps) {
  const clamped = value == null ? null : Math.max(0, Math.min(100, value));
  return (
    <BaseProgress.Root value={clamped} aria-label={label ?? 'Progress'}>
      <BaseProgress.Track className="m3-progress-track">
        {clamped == null ? (
          <div className="m3-progress-indicator m3-progress-indeterminate" />
        ) : (
          <BaseProgress.Indicator
            className="m3-progress-indicator"
            style={{ width: `${clamped}%` }}
          />
        )}
      </BaseProgress.Track>
    </BaseProgress.Root>
  );
}

export interface ProgressRingProps {
  size?: number;
  label?: string;
}

export function ProgressRing({ size = 28, label = 'Loading' }: ProgressRingProps) {
  return (
    <svg
      role="progressbar"
      aria-label={label}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      className="m3-spinner"
      style={{ color: 'var(--md-sys-color-primary)' }}
    >
      <circle
        cx="12"
        cy="12"
        r="9"
        stroke="currentColor"
        strokeOpacity="0.2"
        strokeWidth="2.5"
      />
      <path
        d="M12 3a9 9 0 0 1 9 9"
        stroke="currentColor"
        strokeWidth="2.5"
        strokeLinecap="round"
      />
    </svg>
  );
}
