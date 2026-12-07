import type { ReactNode } from 'react';
import { Check } from 'lucide-react';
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

export function Segmented<T extends string>({
  value,
  onValueChange,
  options,
  ariaLabel,
  showSelectedCheck = false,
  className,
}: SegmentedProps<T>) {
  return (
    <div
      role="radiogroup"
      aria-label={ariaLabel}
      data-slot="segmented"
      className={cn(
        'glass-subtle inline-flex max-w-full flex-wrap items-center gap-1 rounded-full p-1',
        className,
      )}
    >
      {options.map((opt) => {
        const selected = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="radio"
            aria-checked={selected}
            data-selected={selected ? 'true' : 'false'}
            disabled={opt.disabled}
            onClick={() => onValueChange(opt.value)}
            className={cn(
              'inline-flex h-8 min-w-11 items-center justify-center gap-1.5 rounded-full px-3 text-xs font-medium whitespace-nowrap transition-all duration-150 outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-45',
              selected
                ? 'bg-primary/15 text-primary shadow-xs dark:bg-primary/25'
                : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground',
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
