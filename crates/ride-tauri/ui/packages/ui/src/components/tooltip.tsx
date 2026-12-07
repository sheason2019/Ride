import { Tooltip as BaseTooltip } from '@base-ui/react/tooltip';
import { cn } from '../lib/utils';

export function TooltipProvider({ delay = 250, ...props }: BaseTooltip.Provider.Props) {
  return <BaseTooltip.Provider data-slot="tooltip-provider" delay={delay} {...props} />;
}

export const Tooltip = BaseTooltip.Root;
export const TooltipTrigger = BaseTooltip.Trigger;

export function TooltipContent({
  className,
  sideOffset = 6,
  side = 'top',
  children,
  ...props
}: BaseTooltip.Popup.Props & {
  sideOffset?: number;
  side?: 'top' | 'bottom' | 'left' | 'right';
}) {
  return (
    <BaseTooltip.Portal>
      <BaseTooltip.Positioner side={side} sideOffset={sideOffset} className="z-70">
        <BaseTooltip.Popup
          data-slot="tooltip-content"
          className={cn(
            'glass-elevated z-70 max-w-xs rounded-lg px-2.5 py-1 text-xs font-medium text-foreground shadow-sm outline-none data-[open]:animate-in data-[closed]:animate-out data-[closed]:fade-out-0 data-[open]:fade-in-0',
            className,
          )}
          {...props}
        >
          {children}
        </BaseTooltip.Popup>
      </BaseTooltip.Positioner>
    </BaseTooltip.Portal>
  );
}
