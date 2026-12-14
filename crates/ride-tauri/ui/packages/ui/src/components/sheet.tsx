import type { HTMLAttributes } from 'react';
import { Dialog as BaseDialog } from '@base-ui/react/dialog';
import { cva, type VariantProps } from 'class-variance-authority';
import { X } from 'lucide-react';
import { cn } from '../lib/utils';

export const Sheet = BaseDialog.Root;
export const SheetTrigger = BaseDialog.Trigger;
export const SheetClose = BaseDialog.Close;
export const SheetPortal = BaseDialog.Portal;

const sheetVariants = cva(
  'glass-pane-elevated fixed z-50 flex flex-col gap-4 p-5 text-foreground outline-none transition ease-in-out data-[open]:animate-in data-[closed]:animate-out',
  {
    variants: {
      side: {
        top: 'inset-x-0 top-0 ride-sheet-top-bounds rounded-b-2xl data-[closed]:slide-out-to-top data-[open]:slide-in-from-top',
        bottom:
          'inset-x-0 bottom-0 ride-sheet-bottom-bounds rounded-t-2xl data-[closed]:slide-out-to-bottom data-[open]:slide-in-from-bottom',
        left: 'inset-y-0 left-0 h-full w-3/4 max-w-xs ride-sheet-left-bounds rounded-r-2xl data-[closed]:slide-out-to-left data-[open]:slide-in-from-left',
        right:
          'inset-y-0 right-0 h-full w-3/4 max-w-sm ride-sheet-right-bounds rounded-l-2xl data-[closed]:slide-out-to-right data-[open]:slide-in-from-right',
      },
    },
    defaultVariants: {
      side: 'left',
    },
  },
);

export function SheetContent({
  side = 'left',
  className,
  children,
  showCloseButton = true,
  ...props
}: BaseDialog.Popup.Props &
  VariantProps<typeof sheetVariants> & { showCloseButton?: boolean }) {
  const closePositionClass =
    side === 'bottom'
      ? 'top-4 right-[calc(1rem+var(--inset-right,0px))]'
      : side === 'left'
        ? 'top-[calc(1rem+var(--ride-window-chrome-top,0px)+var(--inset-top,0px))] right-4'
        : 'top-[calc(1rem+var(--ride-window-chrome-top,0px)+var(--inset-top,0px))] right-[calc(1rem+var(--inset-right,0px))]';

  const consumedClass =
    side === 'bottom'
      ? 'contents ride-consume-bottom ride-consume-left ride-consume-right ride-consume-keyboard'
      : side === 'top'
        ? 'contents ride-consume-top ride-consume-left ride-consume-right'
        : side === 'left'
          ? 'contents ride-consume-left ride-consume-top ride-consume-bottom ride-consume-keyboard'
          : 'contents ride-consume-right ride-consume-top ride-consume-bottom ride-consume-keyboard';

  return (
    <BaseDialog.Portal>
      <BaseDialog.Backdrop className="glass-scrim fixed inset-0 z-50" />
      <BaseDialog.Popup
        data-slot="sheet-content"
        className={cn(sheetVariants({ side }), className)}
        {...props}
      >
        <div className={consumedClass}>{children}</div>
        {showCloseButton && (
          <BaseDialog.Close
            aria-label="Close"
            className={cn(
              'absolute ride-pressable inline-flex size-8 items-center justify-center rounded-lg bg-glass-control text-muted-foreground hover:bg-glass-control-hover hover:text-foreground active:bg-glass-control-active focus-visible:ring-[3px] focus-visible:ring-ring/40 outline-none cursor-pointer',
              closePositionClass,
            )}
          >
            <X className="size-4" />
          </BaseDialog.Close>
        )}
      </BaseDialog.Popup>
    </BaseDialog.Portal>
  );
}

export function SheetHeader({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div data-slot="sheet-header" className={cn('flex flex-col gap-1', className)} {...props} />;
}

export function SheetFooter({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return <div data-slot="sheet-footer" className={cn('mt-auto flex flex-col gap-3', className)} {...props} />;
}

export function SheetTitle({ className, ...props }: BaseDialog.Title.Props) {
  return <BaseDialog.Title data-slot="sheet-title" className={cn('text-base font-semibold', className)} {...props} />;
}

export function SheetDescription({ className, ...props }: BaseDialog.Description.Props) {
  return (
    <BaseDialog.Description
      data-slot="sheet-description"
      className={cn('text-sm text-muted-foreground', className)}
      {...props}
    />
  );
}
