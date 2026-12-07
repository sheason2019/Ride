import type { ReactNode } from 'react';
import { Dialog as BaseDialog } from '@base-ui/react/dialog';

export interface DialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  description?: ReactNode;
  icon?: ReactNode;
  actions?: ReactNode;
  children: ReactNode;
  dismissible?: boolean;
}

export function Dialog({
  open,
  onOpenChange,
  title,
  description,
  icon,
  actions,
  children,
  dismissible = true,
}: DialogProps) {
  return (
    <BaseDialog.Root
      open={open}
      onOpenChange={(next) => {
        if (!next && !dismissible) return;
        onOpenChange(next);
      }}
      disablePointerDismissal={!dismissible}
    >
      <BaseDialog.Portal>
        <BaseDialog.Backdrop className="m3-dialog-backdrop" />
        <BaseDialog.Popup className="m3-dialog-popup">
          {icon && (
            <div
              style={{
                display: 'flex',
                justifyContent: 'center',
                marginBottom: '16px',
                color: 'var(--md-sys-color-secondary)',
              }}
            >
              {icon}
            </div>
          )}
          <BaseDialog.Title
            style={{
              margin: 0,
              textAlign: icon ? 'center' : 'left',
              fontSize: 'var(--md-sys-typescale-headline-small-size)',
              lineHeight: 'var(--md-sys-typescale-headline-small-line-height)',
              fontWeight: 'var(--md-sys-typescale-headline-small-weight)',
              color: 'var(--md-sys-color-on-surface)',
            }}
          >
            {title}
          </BaseDialog.Title>
          {description && (
            <BaseDialog.Description
              style={{
                marginTop: '12px',
                marginBottom: 0,
                fontSize: 'var(--md-sys-typescale-body-medium-size)',
                lineHeight: 'var(--md-sys-typescale-body-medium-line-height)',
                color: 'var(--md-sys-color-on-surface-variant)',
              }}
            >
              {description}
            </BaseDialog.Description>
          )}
          <div style={{ marginTop: '16px' }}>{children}</div>
          {actions && (
            <div
              style={{
                display: 'flex',
                justifyContent: 'flex-end',
                gap: '8px',
                marginTop: '24px',
              }}
            >
              {actions}
            </div>
          )}
        </BaseDialog.Popup>
      </BaseDialog.Portal>
    </BaseDialog.Root>
  );
}
