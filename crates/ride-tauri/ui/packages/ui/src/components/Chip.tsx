import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Check, X } from 'lucide-react';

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
  className = '',
  children,
  ...props
}: ChipProps) {
  return (
    <button
      type="button"
      data-variant={variant}
      data-selected={selected ? 'true' : 'false'}
      aria-pressed={variant === 'filter' ? selected : undefined}
      className={`m3-chip m3-interactive m3-hit-48 ${className}`.trim()}
      {...props}
    >
      {selected && variant === 'filter' ? (
        <Check size={16} strokeWidth={2} aria-hidden="true" style={{ position: 'relative', zIndex: 1 }} />
      ) : leadingIcon ? (
        <span aria-hidden="true" style={{ position: 'relative', zIndex: 1, display: 'inline-flex' }}>
          {leadingIcon}
        </span>
      ) : null}
      <span style={{ position: 'relative', zIndex: 1 }}>{children}</span>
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
          style={{ position: 'relative', zIndex: 1, display: 'inline-flex', alignItems: 'center' }}
        >
          <X size={14} strokeWidth={2} aria-hidden="true" />
        </span>
      )}
    </button>
  );
}
