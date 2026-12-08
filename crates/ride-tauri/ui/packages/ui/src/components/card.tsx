import type { HTMLAttributes, ReactNode } from 'react';
import { cva, type VariantProps } from 'class-variance-authority';
import { cn } from '../lib/utils';

const cardVariants = cva('rounded-2xl text-card-foreground transition-all duration-150', {
  variants: {
    variant: {
      default: 'glass-surface',
      glass: 'glass-surface',
      'glass-subtle': 'glass-subtle',
      vellum: 'glass-pane-vellum',
      cobalt: 'glass-pane-cobalt',
      amethyst: 'glass-pane-amethyst',
      amber: 'glass-pane-amber',
      emerald: 'glass-pane-emerald',
      rose: 'glass-pane-rose',
      filled: 'glass-surface',
      elevated: 'glass-pane-elevated',
      outline: 'border border-border bg-card/70',
      outlined: 'border border-border bg-card/70',
    },
  },
  defaultVariants: {
    variant: 'glass',
  },
});

export type CardVariant = NonNullable<VariantProps<typeof cardVariants>['variant']>;

export interface CardProps
  extends HTMLAttributes<HTMLDivElement>,
    VariantProps<typeof cardVariants> {
  interactive?: boolean;
  children: ReactNode;
}

export function Card({
  variant = 'glass',
  interactive = false,
  className,
  children,
  ...props
}: CardProps) {
  return (
    <div
      data-slot="card"
      data-variant={variant}
      className={cn(
        cardVariants({ variant }),
        'p-4',
        interactive && 'cursor-pointer hover:brightness-[1.02] active:scale-[0.995]',
        className,
      )}
      {...props}
    >
      {children}
    </div>
  );
}

export function CardHeader({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="card-header"
      className={cn('grid auto-rows-min items-start gap-1.5', className)}
      {...props}
    />
  );
}

export function CardTitle({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="card-title"
      className={cn('text-base leading-snug font-semibold', className)}
      {...props}
    />
  );
}

export function CardDescription({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="card-description"
      className={cn('text-sm text-muted-foreground', className)}
      {...props}
    />
  );
}

export function CardAction({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="card-action"
      className={cn('col-start-2 row-span-2 row-start-1 self-start justify-self-end', className)}
      {...props}
    />
  );
}

export function CardContent({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div data-slot="card-content" className={cn('pt-2', className)} {...props} />;
}

export function CardFooter({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="card-footer"
      className={cn('flex items-center gap-2 pt-3', className)}
      {...props}
    />
  );
}
