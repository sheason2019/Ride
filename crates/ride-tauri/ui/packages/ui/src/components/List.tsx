import type { HTMLAttributes, ReactNode } from 'react';
import { cn } from '../lib/utils';

export function List({ className, children, ...props }: HTMLAttributes<HTMLUListElement>) {
  return (
    <ul data-slot="list" className={cn('m-0 flex list-none flex-col gap-1 p-0', className)} {...props}>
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
  className,
  style,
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
      className={cn(
        'flex items-center gap-3 rounded-xl px-3 py-2 text-foreground outline-none',
        lines === 1 && 'min-h-11',
        lines === 2 && 'min-h-14',
        lines === 3 && 'min-h-16',
        interactive && 'ride-pressable-row cursor-pointer focus-visible:ring-[3px] focus-visible:ring-ring/40',
        selected && 'bg-primary/12 text-foreground hover:bg-primary/18 dark:bg-primary/20 dark:hover:bg-primary/28',
        disabled && 'pointer-events-none opacity-40',
        className,
      )}
      style={style}
      {...props}
    >
      {leading && <span className="inline-flex shrink-0 items-center">{leading}</span>}
      <div className="min-w-0 flex-1">
        <div className={cn('truncate text-sm', selected ? 'font-medium' : 'font-normal')}>
          {title}
        </div>
        {supporting && (
          <div className="truncate text-xs text-muted-foreground">{supporting}</div>
        )}
      </div>
      {trailing && (
        <div className="inline-flex shrink-0 items-center gap-1" onClick={(e) => e.stopPropagation()}>
          {trailing}
        </div>
      )}
    </li>
  );
}

export function ListDivider() {
  return <li role="separator" className="my-1 h-px bg-glass-lead-line-subtle" />;
}
