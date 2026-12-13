import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cn } from '../lib/utils';

export type IconButtonVariant =
  | 'standard'
  | 'filled'
  | 'tonal'
  | 'outlined'
  | 'glass'
  | 'ghost'
  | 'destructive';

export type IconButtonSize = 'xs' | 'sm' | 's' | 'default' | 'm' | 'lg' | 'l';

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: IconButtonVariant;
  size?: IconButtonSize;
  selected?: boolean;
  label: string;
  children: ReactNode;
}

const frostedControl =
  'bg-glass-control text-muted-foreground hover:bg-glass-control-hover hover:text-foreground active:bg-glass-control-active';

const variantMap: Record<IconButtonVariant, string> = {
  standard: frostedControl,
  filled:
    'bg-primary text-primary-foreground shadow-xs hover:bg-[var(--glass-primary-hover-bg)] active:bg-[var(--glass-primary-active-bg)]',
  tonal: frostedControl,
  outlined: `${frostedControl} border border-glass-lead-line`,
  glass: frostedControl,
  ghost: frostedControl,
  destructive:
    'bg-glass-control text-muted-foreground hover:bg-destructive/16 hover:text-destructive active:bg-destructive/24 active:text-destructive',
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
        selected &&
          'bg-primary/14 text-primary hover:bg-primary/22 active:bg-primary/30 dark:bg-primary/22 dark:hover:bg-primary/30 dark:active:bg-primary/38',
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
