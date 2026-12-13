import type { ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cva, type VariantProps } from 'class-variance-authority';
import { cn } from '../lib/utils';

const solidPrimary =
  'bg-primary text-primary-foreground shadow-xs hover:bg-[var(--glass-primary-hover-bg)] active:bg-[var(--glass-primary-active-bg)]';
const frostedControl =
  'bg-glass-control text-foreground hover:bg-glass-control-hover active:bg-glass-control-active';
const cobaltGlass =
  'bg-primary/12 text-primary hover:bg-primary/20 active:bg-primary/28 dark:bg-primary/18 dark:hover:bg-primary/26 dark:active:bg-primary/35';
const transparentGhost =
  'bg-transparent text-foreground/85 hover:bg-glass-control-hover hover:text-foreground active:bg-glass-control-active';

const buttonVariants = cva(
  "relative ride-pressable inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg text-sm font-medium whitespace-nowrap outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:border-ring disabled:pointer-events-none disabled:opacity-60 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4 [&::after]:content-[''] [&::after]:absolute [&::after]:inset-x-0 [&::after]:-inset-y-[6px]",
  {
    variants: {
      variant: {
        default: solidPrimary,
        filled: solidPrimary,
        destructive:
          'bg-destructive/12 text-destructive hover:bg-destructive/20 active:bg-destructive/28 dark:hover:bg-destructive/24 dark:active:bg-destructive/34 focus-visible:ring-destructive/25',
        outline: `${frostedControl} border border-glass-lead-line`,
        outlined: `${frostedControl} border border-glass-lead-line`,
        secondary: frostedControl,
        tonal: frostedControl,
        elevated: frostedControl,
        ghost: transparentGhost,
        text: 'bg-transparent text-primary hover:bg-primary/10 active:bg-primary/18',
        link: 'bg-transparent text-primary underline underline-offset-4 hover:text-primary/85',
        glass: frostedControl,
        cobalt: cobaltGlass,
        'glass-primary': cobaltGlass,
      },
      size: {
        xs: 'h-8 gap-1.5 rounded-lg px-3 text-[13px]',
        sm: 'h-8 gap-1.5 rounded-lg px-3 text-[13px]',
        s: 'h-9 gap-1.5 rounded-lg px-4 text-sm',
        default: 'h-9 gap-1.5 rounded-lg px-4 text-sm',
        m: 'h-10 gap-1.5 rounded-xl px-6 text-sm',
        lg: 'h-10 gap-1.5 rounded-xl px-6 text-sm',
        l: 'h-10 gap-1.5 rounded-xl px-6 text-sm',
        icon: 'size-9 rounded-lg',
        'icon-xs': 'size-8 rounded-lg',
        'icon-sm': 'size-8 rounded-lg',
        'icon-lg': 'size-10 rounded-xl',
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
