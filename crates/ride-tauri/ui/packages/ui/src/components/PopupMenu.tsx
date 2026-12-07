import type { ReactElement, ReactNode } from 'react';
import { Menu } from '@base-ui/react/menu';

export interface PopupMenuItem {
  id: string;
  label: string;
  icon?: ReactNode;
  disabled?: boolean;
  danger?: boolean;
  onSelect: () => void;
}

export interface PopupMenuProps {
  trigger: ReactElement;
  items: PopupMenuItem[];
  align?: 'start' | 'center' | 'end';
  side?: 'top' | 'bottom' | 'left' | 'right';
}

export function PopupMenu({ trigger, items, align = 'end', side = 'bottom' }: PopupMenuProps) {
  return (
    <Menu.Root>
      <Menu.Trigger render={trigger} />
      <Menu.Portal>
        <Menu.Positioner side={side} align={align} sideOffset={6}>
          <Menu.Popup className="m3-menu-popup">
            {items.map((item) => (
              <Menu.Item
                key={item.id}
                disabled={item.disabled}
                onClick={item.onSelect}
                className="m3-menu-item"
                style={{
                  color: item.danger ? 'var(--md-sys-color-error)' : undefined,
                  opacity: item.disabled ? 0.38 : undefined,
                }}
              >
                {item.icon && <span aria-hidden="true" style={{ display: 'inline-flex' }}>{item.icon}</span>}
                <span>{item.label}</span>
              </Menu.Item>
            ))}
          </Menu.Popup>
        </Menu.Positioner>
      </Menu.Portal>
    </Menu.Root>
  );
}
