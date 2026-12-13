import { Select as BaseSelect } from '@base-ui/react/select';
import { Check, ChevronDown } from 'lucide-react';
import { cn } from '../lib/utils';

export const Select = BaseSelect.Root;
export const SelectGroup = BaseSelect.Group;
export const SelectValue = BaseSelect.Value;

export function SelectTrigger({
  className,
  size = 'default',
  children,
  ...props
}: BaseSelect.Trigger.Props & { size?: 'sm' | 'default' }) {
  return (
    <BaseSelect.Trigger
      data-slot="select-trigger"
      data-size={size}
      className={cn(
        'flex w-full items-center justify-between gap-2 rounded-xl border border-glass-field-border bg-glass-field px-3 text-sm text-foreground whitespace-nowrap transition-[color,background-color,box-shadow,border-color] outline-none select-none cursor-pointer hover:bg-glass-field-hover focus-visible:border-ring focus-visible:bg-glass-field-focus focus-visible:ring-[3px] focus-visible:ring-ring/35 disabled:cursor-not-allowed disabled:opacity-50 data-[size=default]:h-9 data-[size=sm]:h-8 *:data-[slot=select-value]:line-clamp-1',
        className,
      )}
      {...props}
    >
      {children}
      <BaseSelect.Icon
        render={<ChevronDown className="size-4 text-muted-foreground pointer-events-none shrink-0" />}
      />
    </BaseSelect.Trigger>
  );
}

export function SelectContent({
  className,
  children,
  sideOffset = 6,
  align = 'start',
  ...props
}: BaseSelect.Popup.Props & {
  sideOffset?: number;
  align?: 'start' | 'center' | 'end';
}) {
  return (
    <BaseSelect.Portal>
      <BaseSelect.Positioner sideOffset={sideOffset} align={align} className="z-60 outline-none select-none">
        <BaseSelect.Popup
          data-slot="select-content"
          className={cn(
            'glass-pane-elevated relative z-60 min-w-[var(--anchor-width)] max-h-72 overflow-y-auto rounded-2xl p-1 text-popover-foreground outline-none data-[open]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[open]:fade-in-0 data-[closed]:zoom-out-95 data-[open]:zoom-in-95',
            className,
          )}
          {...props}
        >
          <BaseSelect.List className="flex flex-col gap-0.5">{children}</BaseSelect.List>
        </BaseSelect.Popup>
      </BaseSelect.Positioner>
    </BaseSelect.Portal>
  );
}

export function SelectLabel({ className, ...props }: BaseSelect.GroupLabel.Props) {
  return (
    <BaseSelect.GroupLabel
      data-slot="select-label"
      className={cn('px-2.5 py-1 text-xs font-medium text-muted-foreground', className)}
      {...props}
    />
  );
}

export function SelectItem({ className, children, ...props }: BaseSelect.Item.Props) {
  return (
    <BaseSelect.Item
      data-slot="select-item"
      className={cn(
        'relative flex w-full cursor-pointer items-center gap-2 rounded-xl py-1.5 pr-8 pl-2.5 text-sm outline-none select-none data-[highlighted]:bg-accent data-[highlighted]:text-accent-foreground data-[disabled]:pointer-events-none data-[disabled]:opacity-45',
        className,
      )}
      {...props}
    >
      <BaseSelect.ItemText className="flex-1 truncate">{children}</BaseSelect.ItemText>
      <span className="pointer-events-none absolute right-2 flex size-4 items-center justify-center">
        <BaseSelect.ItemIndicator>
          <Check className="size-3.5 text-primary" />
        </BaseSelect.ItemIndicator>
      </span>
    </BaseSelect.Item>
  );
}

export function SelectSeparator({ className, ...props }: BaseSelect.Separator.Props) {
  return (
    <BaseSelect.Separator
      data-slot="select-separator"
      className={cn('my-1 h-px bg-glass-lead-line-subtle', className)}
      {...props}
    />
  );
}
