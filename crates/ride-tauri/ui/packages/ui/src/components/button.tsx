import type { ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';
import { cva, type VariantProps } from 'class-variance-authority';
import { cn } from '../lib/utils';

const solidPrimary = 'bg-primary text-primary-foreground';
const frostedGhost =
  'bg-foreground/[0.04] [backdrop-filter:var(--glass-backdrop-surface,blur(20px)_saturate(160%))] text-foreground';
const cobaltGlass =
  'bg-primary/10 [backdrop-filter:var(--glass-backdrop-cobalt,blur(24px)_saturate(165%))] text-primary';

const buttonVariants = cva(
  "relative ride-pressable inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg text-sm font-medium whitespace-nowrap outline-none select-none cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/50 focus-visible:border-ring disabled:pointer-events-none disabled:opacity-60 [&_svg]:pointer-events-none [&_svg]:shrink-0 [&_svg:not([class*='size-'])]:size-4 [&::after]:content-[''] [&::after]:absolute [&::after]:inset-x-0 [&::after]:-inset-y-[6px]",
  {
    variants: {
      variant: {
        default: solidPrimary,
        filled: solidPrimary,
        destructive: 'bg-destructive/10 text-destructive focus-visible:ring-destructive/20',
        outline: frostedGhost,
        outlined: frostedGhost,
        secondary: frostedGhost,
        tonal: frostedGhost,
        elevated: frostedGhost,
        ghost: frostedGhost,
        text: 'text-primary',
        link: 'text-primary underline underline-offset-4',
        glass: frostedGhost,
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
