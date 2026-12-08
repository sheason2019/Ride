import { Popover as BasePopover } from '@base-ui/react/popover';
import { cn } from '../lib/utils';

export const Popover = BasePopover.Root;
export const PopoverTrigger = BasePopover.Trigger;
export const PopoverClose = BasePopover.Close;

export function PopoverContent({
  className,
  align = 'center',
  side = 'bottom',
  sideOffset = 6,
  children,
  ...props
}: BasePopover.Popup.Props & {
  align?: 'start' | 'center' | 'end';
  side?: 'top' | 'bottom' | 'left' | 'right';
  sideOffset?: number;
}) {
  return (
    <BasePopover.Portal>
      <BasePopover.Positioner align={align} side={side} sideOffset={sideOffset} className="z-60">
        <BasePopover.Popup
          data-slot="popover-content"
          className={cn(
            'glass-pane-elevated z-60 w-72 origin-[var(--transform-origin)] rounded-xl p-3 text-popover-foreground outline-none transition-[scale,opacity] duration-[170ms] ease-[var(--ease-out-quint)] data-[starting-style]:scale-95 data-[starting-style]:opacity-0 data-[ending-style]:scale-95 data-[ending-style]:opacity-0 data-[ending-style]:duration-[110ms]',
            className,
          )}
          {...props}
        >
          {children}
        </BasePopover.Popup>
      </BasePopover.Positioner>
    </BasePopover.Portal>
  );
}
