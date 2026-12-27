import { ContextMenu as BaseContextMenu } from '@base-ui/react/context-menu';
import { cn } from '../lib/utils';
import { MENU_ITEM_CLASS, MENU_POPUP_CLASS } from './dropdown-menu';

export const ContextMenu = BaseContextMenu.Root;
export const ContextMenuTrigger = BaseContextMenu.Trigger;
export const ContextMenuGroup = BaseContextMenu.Group;

export function ContextMenuContent({
  className,
  align,
  side,
  sideOffset,
  alignOffset,
  children,
  ...props
}: BaseContextMenu.Popup.Props & {
  align?: BaseContextMenu.Positioner.Props['align'];
  side?: BaseContextMenu.Positioner.Props['side'];
  sideOffset?: BaseContextMenu.Positioner.Props['sideOffset'];
  alignOffset?: BaseContextMenu.Positioner.Props['alignOffset'];
}) {
  return (
    <BaseContextMenu.Portal>
      <BaseContextMenu.Positioner
        align={align}
        side={side}
        sideOffset={sideOffset}
        alignOffset={alignOffset}
        className="z-[250]"
      >
        <BaseContextMenu.Popup
          data-slot="context-menu-content"
          className={cn(MENU_POPUP_CLASS, 'z-[250] min-w-40', className)}
          {...props}
        >
          {children}
        </BaseContextMenu.Popup>
      </BaseContextMenu.Positioner>
    </BaseContextMenu.Portal>
  );
}

export function ContextMenuItem({
  className,
  variant = 'default',
  ...props
}: BaseContextMenu.Item.Props & { variant?: 'default' | 'destructive' }) {
  return (
    <BaseContextMenu.Item
      data-slot="context-menu-item"
      data-variant={variant}
      className={cn(MENU_ITEM_CLASS, className)}
      {...props}
    />
  );
}

export function ContextMenuLabel({ className, ...props }: BaseContextMenu.GroupLabel.Props) {
  return (
    <BaseContextMenu.GroupLabel
      data-slot="context-menu-label"
      className={cn('px-2.5 py-1.5 text-xs font-medium text-muted-foreground', className)}
      {...props}
    />
  );
}

export function ContextMenuSeparator({ className, ...props }: BaseContextMenu.Separator.Props) {
  return (
    <BaseContextMenu.Separator
      data-slot="context-menu-separator"
      className={cn('my-1 h-px bg-glass-lead-line-subtle', className)}
      {...props}
    />
  );
}
