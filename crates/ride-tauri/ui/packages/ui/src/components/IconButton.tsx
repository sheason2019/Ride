import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cn } from '../lib/utils';

export type IconButtonVariant = 'standard' | 'filled' | 'tonal' | 'outlined' | 'glass' | 'ghost';

export type IconButtonSize = 'xs' | 'sm' | 's' | 'default' | 'm' | 'lg' | 'l';

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: IconButtonVariant;
  size?: IconButtonSize;
  selected?: boolean;
  label: string;
  children: ReactNode;
}

const frostedGhost =
  'bg-foreground/[0.04] [backdrop-filter:var(--glass-backdrop-surface,blur(20px)_saturate(160%))] text-muted-foreground';

const variantMap: Record<IconButtonVariant, string> = {
  standard: frostedGhost,
  filled: 'bg-primary text-primary-foreground',
  tonal: frostedGhost,
  outlined: frostedGhost,
  glass: frostedGhost,
  ghost: frostedGhost,
};

const sizeMap: Record<IconButtonSize, string> = {
  xs: 'size-8',
  sm: 'size-8',
  s: 'size-9',
  default: 'size-9',
  m: 'size-10 rounded-xl',
  lg: 'size-10 rounded-xl',
  l: 'size-10 rounded-xl',
};

export function IconButton({
  variant = 'standard',
  size = 'default',
  selected = false,
  label,
  className,
  children,
  ...props
}: IconButtonProps) {
  return (
    <BaseButton
      aria-label={label}
      title={props.title ?? label}
      aria-pressed={props['aria-pressed'] ?? (selected ? true : undefined)}
      data-slot="icon-button"
      data-variant={variant}
      data-size={size}
      data-selected={selected ? 'true' : 'false'}
      className={cn(
        // Touch extension grows vertically only: square icon buttons sit in gap-1 rows, so horizontal growth would overlap neighbours.
        'relative ride-pressable inline-flex shrink-0 items-center justify-center rounded-lg outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-55 [&::after]:content-[""] [&::after]:absolute [&::after]:inset-x-0 [&::after]:-inset-y-[6px]',
        variantMap[variant],
        sizeMap[size],
        selected && 'bg-secondary text-secondary-foreground',
        className,
      )}
      {...props}
    >
      <span aria-hidden="true" className="inline-flex items-center justify-center">
        {children}
      </span>
    </BaseButton>
  );
}
