import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Check, X } from 'lucide-react';
import { cn } from '../lib/utils';

export type ChipVariant = 'assist' | 'filter' | 'input' | 'suggestion';

export interface ChipProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ChipVariant;
  selected?: boolean;
  leadingIcon?: ReactNode;
  onRemove?: () => void;
  removeLabel?: string;
}

export function Chip({
  variant = 'filter',
  selected = false,
  leadingIcon,
  onRemove,
  removeLabel = 'Remove',
  className,
  children,
  ...props
}: ChipProps) {
  return (
    <button
      type="button"
      data-slot="chip"
      data-variant={variant}
      data-selected={selected ? 'true' : 'false'}
      aria-pressed={variant === 'filter' ? selected : undefined}
      className={cn(
        'ride-pressable inline-flex h-7 items-center gap-1.5 rounded-full border px-3 text-xs font-medium whitespace-nowrap outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-55',
        selected
          ? 'border-transparent bg-primary/14 text-primary hover:bg-primary/22 active:bg-primary/30 dark:bg-primary/22 dark:hover:bg-primary/30'
          : 'border-transparent bg-glass-control text-muted-foreground hover:bg-glass-control-hover hover:text-foreground active:bg-glass-control-active',
        className,
      )}
      {...props}
    >
      {selected && variant === 'filter' ? (
        <Check size={13} strokeWidth={2} aria-hidden="true" />
      ) : leadingIcon ? (
        <span aria-hidden="true" className="inline-flex">
          {leadingIcon}
        </span>
      ) : null}
      <span className="inline-flex items-center gap-1">{children}</span>
      {onRemove && (
        <span
          role="button"
          tabIndex={0}
          aria-label={removeLabel}
          onClick={(e) => {
            e.stopPropagation();
            onRemove();
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              e.stopPropagation();
              onRemove();
            }
          }}
          className="inline-flex items-center rounded-full p-0.5 focus-visible:ring-[3px] focus-visible:ring-ring/40 outline-none"
        >
          <X size={12} strokeWidth={2} aria-hidden="true" />
        </span>
      )}
    </button>
  );
}
