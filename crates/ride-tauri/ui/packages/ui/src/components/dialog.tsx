import type { HTMLAttributes, ReactNode } from 'react';
import { Dialog as BaseDialog } from '@base-ui/react/dialog';
import { X } from 'lucide-react';
import { cn } from '../lib/utils';

export interface DialogProps {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  title?: ReactNode;
  description?: ReactNode;
  icon?: ReactNode;
  actions?: ReactNode;
  children?: ReactNode;
  dismissible?: boolean;
}

export function Dialog({
  open,
  defaultOpen,
  onOpenChange,
  title,
  description,
  icon,
  actions,
  children,
  dismissible = true,
}: DialogProps) {
  const handleOpenChange: NonNullable<BaseDialog.Root.Props['onOpenChange']> = (
    next,
    eventDetails,
  ) => {
    if (!next && !dismissible) {
      eventDetails.cancel();
      return;
    }
    onOpenChange?.(next);
  };

  if (title !== undefined) {
    return (
      <BaseDialog.Root
        open={open}
        defaultOpen={defaultOpen}
        onOpenChange={handleOpenChange}
        disablePointerDismissal={!dismissible}
      >
        <DialogContent showCloseButton={false}>
          {icon && (
            <div className="mb-1 flex justify-center text-primary">{icon}</div>
          )}
          <DialogHeader className={icon ? 'text-center' : undefined}>
            <DialogTitle>{title}</DialogTitle>
            {description && <DialogDescription>{description}</DialogDescription>}
          </DialogHeader>
          <div className="mt-1">{children}</div>
          {actions && <DialogFooter>{actions}</DialogFooter>}
        </DialogContent>
      </BaseDialog.Root>
    );
  }

  return (
    <BaseDialog.Root
      open={open}
      defaultOpen={defaultOpen}
      onOpenChange={handleOpenChange}
      disablePointerDismissal={!dismissible}
    >
      {children}
    </BaseDialog.Root>
  );
}

export const DialogTrigger = BaseDialog.Trigger;
export const DialogPortal = BaseDialog.Portal;
export const DialogClose = BaseDialog.Close;

export function DialogOverlay({ className, ...props }: BaseDialog.Backdrop.Props) {
  return (
    <BaseDialog.Backdrop
      data-slot="dialog-overlay"
      className={cn(
        'fixed inset-0 z-50 bg-black/32 backdrop-blur-xs transition-opacity duration-[180ms] ease-[var(--ease-out-quint)] data-[starting-style]:opacity-0 data-[ending-style]:opacity-0 data-[ending-style]:duration-[130ms] motion-reduce:transition-none',
        className,
      )}
      {...props}
    />
  );
}

export function DialogContent({
  className,
  children,
  showCloseButton = true,
  ...props
}: BaseDialog.Popup.Props & { showCloseButton?: boolean }) {
  return (
    <BaseDialog.Portal>
      <DialogOverlay />
      <BaseDialog.Popup
        data-slot="dialog-content"
        className={cn(
          'glass-pane-elevated fixed top-1/2 left-1/2 z-50 grid w-full max-w-[min(560px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 gap-4 rounded-2xl border-0 p-6 text-foreground outline-none max-h-[calc(100vh-3rem)] overflow-y-auto [transform:translate3d(0,0,0)_scale(1)] transition-[transform,opacity] duration-[200ms] ease-[var(--ease-out-quint)] data-[starting-style]:[transform:translate3d(0,8px,0)_scale(0.96)] data-[starting-style]:opacity-0 data-[ending-style]:[transform:translate3d(0,6px,0)_scale(0.96)] data-[ending-style]:opacity-0 data-[ending-style]:duration-[140ms] motion-reduce:transition-none motion-reduce:data-[starting-style]:[transform:none] motion-reduce:data-[ending-style]:[transform:none]',
          className,
        )}
        {...props}
      >
        {children}
        {showCloseButton && (
          <BaseDialog.Close
            aria-label="Close"
            className="absolute top-4 right-4 inline-flex size-8 items-center justify-center rounded-lg text-muted-foreground transition-colors hover:bg-accent hover:text-foreground focus-visible:ring-[3px] focus-visible:ring-ring/40 outline-none cursor-pointer"
          >
            <X className="size-4" />
          </BaseDialog.Close>
        )}
      </BaseDialog.Popup>
    </BaseDialog.Portal>
  );
}

export function DialogHeader({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="dialog-header"
      className={cn('flex flex-col gap-1.5 text-left', className)}
      {...props}
    />
  );
}

export function DialogFooter({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      data-slot="dialog-footer"
      className={cn('flex flex-col-reverse gap-2 sm:flex-row sm:justify-end pt-2', className)}
      {...props}
    />
  );
}

export function DialogTitle({ className, ...props }: BaseDialog.Title.Props) {
  return (
    <BaseDialog.Title
      data-slot="dialog-title"
      className={cn('text-lg leading-snug font-semibold tracking-tight text-foreground', className)}
      {...props}
    />
  );
}

export function DialogDescription({ className, ...props }: BaseDialog.Description.Props) {
  return (
    <BaseDialog.Description
      data-slot="dialog-description"
      className={cn('text-sm leading-relaxed text-muted-foreground', className)}
      {...props}
    />
  );
}
