import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cn } from '../lib/utils';

export type IconButtonVariant = 'standard' | 'filled' | 'tonal' | 'outlined' | 'glass';

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: IconButtonVariant;
  selected?: boolean;
  label: string;
  children: ReactNode;
}

const variantMap: Record<IconButtonVariant, string> = {
  standard: 'bg-transparent text-muted-foreground hover:bg-accent/70 hover:text-foreground',
  filled: 'bg-primary text-primary-foreground shadow-sm hover:bg-primary/90',
  tonal: 'bg-secondary text-secondary-foreground hover:bg-secondary/85',
  outlined: 'border border-border bg-background/50 text-foreground hover:bg-accent/70',
  glass: 'glass-surface text-foreground hover:bg-accent/65',
};

export function IconButton({
  variant = 'standard',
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
      data-selected={selected ? 'true' : 'false'}
      className={cn(
        'inline-flex size-9 shrink-0 items-center justify-center rounded-xl transition-all duration-150 outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-40',
        variantMap[variant],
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
