import type { HTMLAttributes, ReactNode } from 'react';

export function List({
  className = '',
  children,
  ...props
}: HTMLAttributes<HTMLUListElement>) {
  return (
    <ul className={`m3-list ${className}`.trim()} {...props}>
      {children}
    </ul>
  );
}

export interface ListItemProps extends Omit<HTMLAttributes<HTMLLIElement>, 'title'> {
  leading?: ReactNode;
  title: ReactNode;
  supporting?: ReactNode;
  trailing?: ReactNode;
  lines?: 1 | 2 | 3;
  selected?: boolean;
  onPress?: () => void;
  disabled?: boolean;
}

export function ListItem({
  leading,
  title,
  supporting,
  trailing,
  lines = supporting ? 2 : 1,
  selected = false,
  onPress,
  disabled = false,
  className = '',
  ...props
}: ListItemProps) {
  const interactive = Boolean(onPress) && !disabled;
  return (
    <li
      data-lines={lines}
      data-selected={selected ? 'true' : 'false'}
      aria-selected={onPress ? selected : undefined}
      aria-disabled={disabled || undefined}
      tabIndex={interactive ? 0 : undefined}
      role={onPress ? 'option' : undefined}
      onClick={disabled ? undefined : onPress}
      onKeyDown={
        interactive
          ? (e) => {
              if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault();
                onPress?.();
              }
            }
          : undefined
      }
      className={`m3-list-item ${interactive ? 'm3-interactive' : ''} ${className}`.trim()}
      style={{
        cursor: interactive ? 'pointer' : undefined,
        opacity: disabled ? 0.38 : undefined,
      }}
      {...props}
    >
      {leading && (
        <span aria-hidden="true" style={{ display: 'inline-flex', alignItems: 'center', position: 'relative', zIndex: 1 }}>
          {leading}
        </span>
      )}
      <div style={{ flex: 1, minWidth: 0, position: 'relative', zIndex: 1 }}>
        <div
          style={{
            fontSize: 'var(--md-sys-typescale-body-large-size)',
            lineHeight: 1.4,
            fontWeight: selected ? 500 : 400,
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap',
          }}
        >
          {title}
        </div>
        {supporting && (
          <div
            style={{
              fontSize: 'var(--md-sys-typescale-body-medium-size)',
              lineHeight: 1.4,
              color: selected
                ? 'var(--md-sys-color-on-secondary-container)'
                : 'var(--md-sys-color-on-surface-variant)',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              whiteSpace: 'nowrap',
            }}
          >
            {supporting}
          </div>
        )}
      </div>
      {trailing && (
        <div
          style={{ display: 'inline-flex', alignItems: 'center', gap: '4px', position: 'relative', zIndex: 1 }}
          onClick={(e) => e.stopPropagation()}
        >
          {trailing}
        </div>
      )}
    </li>
  );
}

export function ListDivider() {
  return <li role="separator" className="m3-list-divider" />;
}
