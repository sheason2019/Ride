import type { ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cva, type VariantProps } from 'class-variance-authority';
import { cn } from '../lib/utils';

const buttonVariants = cva(
  "ride-pressable inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg text-sm font-medium whitespace-nowrap outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:border-ring disabled:pointer-events-none disabled:opacity-45 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4",
  {
    variants: {
      variant: {
        default: 'bg-primary text-primary-foreground shadow-sm hover:bg-primary/90',
        filled: 'bg-primary text-primary-foreground shadow-sm hover:bg-primary/90',
        destructive:
          'bg-destructive text-destructive-foreground shadow-sm hover:bg-destructive/90 focus-visible:ring-destructive/30',
        outline:
          'border border-border bg-background/50 text-foreground hover:bg-accent/70 hover:text-accent-foreground',
        outlined:
          'border border-border bg-background/50 text-foreground hover:bg-accent/70 hover:text-accent-foreground',
        secondary: 'bg-secondary text-secondary-foreground hover:bg-secondary/85',
        tonal: 'bg-secondary text-secondary-foreground hover:bg-secondary/85',
        elevated: 'glass-surface text-foreground hover:bg-accent/60',
        ghost: 'text-foreground hover:bg-accent/70 hover:text-accent-foreground',
        text: 'text-primary hover:bg-primary/10',
        link: 'text-primary underline-offset-4 hover:underline',
        glass: 'glass-surface text-foreground hover:bg-accent/65',
        cobalt: 'glass-pane-cobalt text-primary hover:brightness-105',
        'glass-primary':
          'bg-primary/90 text-primary-foreground border border-white/25 shadow-sm backdrop-blur-md hover:bg-primary',
      },
      size: {
        xs: 'h-7 gap-1 rounded-lg px-2.5 text-xs',
        sm: 'h-8 gap-1.5 rounded-lg px-3 text-[13px]',
        s: 'h-9 gap-1.5 rounded-lg px-3.5 text-sm',
        default: 'h-9 rounded-lg px-4 py-2',
        m: 'h-11 rounded-lg px-5 text-base',
        lg: 'h-10 rounded-lg px-6 text-sm',
        l: 'h-12 rounded-xl px-7 text-base',
        icon: 'size-9 rounded-lg',
        'icon-xs': 'size-7 rounded-lg',
        'icon-sm': 'size-8 rounded-lg',
        'icon-lg': 'size-10 rounded-lg',
      },
    },
    defaultVariants: {
      variant: 'default',
      size: 'default',
    },
  },
);

export type ButtonVariant = NonNullable<VariantProps<typeof buttonVariants>['variant']>;
export type ButtonSize = NonNullable<VariantProps<typeof buttonVariants>['size']>;

export interface ButtonProps
  extends BaseButton.Props,
    VariantProps<typeof buttonVariants> {
  leadingIcon?: ReactNode;
  trailingIcon?: ReactNode;
}

export function Button({
  className,
  variant = 'default',
  size = 'default',
  leadingIcon,
  trailingIcon,
  children,
  ...props
}: ButtonProps) {
  return (
    <BaseButton
      data-slot="button"
      data-variant={variant}
      data-size={size}
      className={cn(buttonVariants({ variant, size }), className)}
      {...props}
    >
      {leadingIcon && <span aria-hidden="true" className="inline-flex">{leadingIcon}</span>}
      {children}
      {trailingIcon && <span aria-hidden="true" className="inline-flex">{trailingIcon}</span>}
    </BaseButton>
  );
}

export { buttonVariants };
