import type { HTMLAttributes, ReactNode } from 'react';

export type CardVariant = 'filled' | 'elevated' | 'outlined';

export interface CardProps extends HTMLAttributes<HTMLDivElement> {
  variant?: CardVariant;
  interactive?: boolean;
  children: ReactNode;
}

export function Card({
  variant = 'filled',
  interactive = false,
  className = '',
  children,
  ...props
}: CardProps) {
  return (
    <div
      data-variant={variant}
      className={`m3-card ${interactive ? 'm3-interactive' : ''} ${className}`.trim()}
      {...props}
    >
      {children}
    </div>
  );
}
