import type { ReactNode } from 'react';
import { Check } from 'lucide-react';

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
  className = '',
}: SegmentedProps<T>) {
  return (
    <div role="radiogroup" aria-label={ariaLabel} className={`m3-segmented ${className}`.trim()}>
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
            className="m3-segmented-item m3-interactive m3-hit-48"
          >
            {selected && showSelectedCheck ? (
              <Check size={16} strokeWidth={2} aria-hidden="true" style={{ position: 'relative', zIndex: 1 }} />
            ) : opt.icon ? (
              <span aria-hidden="true" style={{ position: 'relative', zIndex: 1, display: 'inline-flex' }}>
                {opt.icon}
              </span>
            ) : null}
            <span style={{ position: 'relative', zIndex: 1 }}>{opt.label}</span>
          </button>
        );
      })}
    </div>
  );
}
