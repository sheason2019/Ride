import type { ButtonHTMLAttributes, ReactNode } from 'react';
import { Button as BaseButton } from '@base-ui/react/button';

export type IconButtonVariant = 'standard' | 'filled' | 'tonal' | 'outlined';

export interface IconButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: IconButtonVariant;
  selected?: boolean;
  label: string;
  children: ReactNode;
}

export function IconButton({
  variant = 'standard',
  selected = false,
  label,
  className = '',
  children,
  ...props
}: IconButtonProps) {
  return (
    <BaseButton
      aria-label={label}
      title={props.title ?? label}
      aria-pressed={props['aria-pressed'] ?? (selected ? true : undefined)}
      data-variant={variant}
      data-selected={selected ? 'true' : 'false'}
      className={`m3-icon-btn m3-interactive m3-hit-48 ${className}`.trim()}
      {...props}
    >
      <span aria-hidden="true" style={{ position: 'relative', zIndex: 1, display: 'inline-flex' }}>
        {children}
      </span>
    </BaseButton>
  );
}
