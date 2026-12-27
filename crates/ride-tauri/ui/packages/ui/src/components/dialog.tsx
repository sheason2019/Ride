import { createContext, useContext, useState, type HTMLAttributes, type ReactNode } from 'react';
import { Dialog as BaseDialog } from '@base-ui/react/dialog';
import { X } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { cn, swallowNextOutsideClick } from '../lib/utils';
import { DIALOG_MOTION } from '../lib/motion';

interface DialogMotionContextValue {
  isOpen: boolean;
}

const DialogMotionContext = createContext<DialogMotionContextValue>({ isOpen: false });

function preserveGpuTransform(_latest: unknown, generated: string): string {
  return generated && generated !== 'none' ? `${generated} translateZ(0)` : 'translateZ(0)';
}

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

export function Dialog(props: DialogProps) {
  const {
    open,
    defaultOpen = false,
    onOpenChange,
    title,
    description,
    icon,
    actions,
    children,
    dismissible = true,
  } = props;
  const [internalOpen, setInternalOpen] = useState(defaultOpen);
  const isOpen = open !== undefined ? open : internalOpen;

  const isShorthand =
    'title' in props || 'description' in props || 'icon' in props || 'actions' in props;

  const handleOpenChange: NonNullable<BaseDialog.Root.Props['onOpenChange']> = (
    next,
    eventDetails,
  ) => {
    if (!next && !dismissible) {
      eventDetails.cancel();
      return;
    }
    if (!next && eventDetails.reason === 'outside-press') {
      swallowNextOutsideClick(eventDetails.event);
    }
    if (open === undefined) {
      setInternalOpen(next);
    }
    onOpenChange?.(next);
  };

  return (
    <DialogMotionContext.Provider value={{ isOpen }}>
      <BaseDialog.Root
        open={open}
        defaultOpen={defaultOpen}
        onOpenChange={handleOpenChange}
        disablePointerDismissal={!dismissible}
      >
        {isShorthand ? (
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
        ) : (
          children
        )}
      </BaseDialog.Root>
    </DialogMotionContext.Provider>
  );
}

export const DialogTrigger = BaseDialog.Trigger;
export const DialogPortal = BaseDialog.Portal;
export const DialogClose = BaseDialog.Close;

export function DialogOverlay({
  className,
  ...props
}: Omit<BaseDialog.Backdrop.Props, 'className'> & {
  className?: string;
}) {
  const { isOpen } = useContext(DialogMotionContext);
  const shouldReduceMotion = usePrefersReducedMotion();

  return (
    <BaseDialog.Backdrop
      data-slot="dialog-overlay"
      hidden={false}
      forceRender
      className="fixed inset-0 z-[55]"
      {...props}
    >
      <m.div
        aria-hidden="true"
        data-slot="dialog-overlay-backdrop"
        data-state={isOpen ? 'open' : 'closed'}
        initial={
          shouldReduceMotion
            ? DIALOG_MOTION.reduced.overlayInitial
            : DIALOG_MOTION.overlay.initial
        }
        animate={
          shouldReduceMotion
            ? DIALOG_MOTION.reduced.overlayAnimate
            : DIALOG_MOTION.overlay.animate
        }
        exit={
          shouldReduceMotion
            ? DIALOG_MOTION.reduced.overlayExit
            : DIALOG_MOTION.overlay.exit
        }
        style={{ transform: 'translateZ(0)' }}
        className={cn('glass-scrim pointer-events-none absolute inset-0', className)}
      />
    </BaseDialog.Backdrop>
  );
}

export function DialogContent({
  className,
  children,
  showCloseButton = true,
  placement = 'center',
  ...props
}: BaseDialog.Popup.Props & {
  showCloseButton?: boolean;
  placement?: 'center' | 'top';
}) {
  const { isOpen } = useContext(DialogMotionContext);
  const shouldReduceMotion = usePrefersReducedMotion();

  return (
    <BaseDialog.Portal keepMounted>
      <AnimatePresence>
        {isOpen && <DialogOverlay key="dialog-overlay" />}
        {isOpen && (
          <div
            key="dialog-viewport"
            data-slot="dialog-viewport"
            className={cn(
              'ride-dialog-viewport pointer-events-none fixed inset-0 z-[55] flex justify-center',
              placement === 'top' ? 'ride-dialog-viewport-top items-start' : 'items-center',
            )}
          >
            <BaseDialog.Popup
              data-slot="dialog-content"
              hidden={false}
              className="pointer-events-none flex max-h-full w-full justify-center outline-none data-[closed]:pointer-events-none"
              {...props}
            >
              <m.div
                data-slot="dialog-motion"
                initial={
                  shouldReduceMotion
                    ? DIALOG_MOTION.reduced.popupInitial
                    : DIALOG_MOTION.popup.initial
                }
                animate={
                  shouldReduceMotion
                    ? DIALOG_MOTION.reduced.popupAnimate
                    : DIALOG_MOTION.popup.animate
                }
                exit={
                  shouldReduceMotion
                    ? DIALOG_MOTION.reduced.popupExit
                    : DIALOG_MOTION.popup.exit
                }
                transformTemplate={preserveGpuTransform}
                className={cn(
                  'glass-pane-overlay ride-dialog-surface pointer-events-auto relative grid max-h-full w-full gap-4 rounded-2xl p-6 text-foreground outline-none overflow-y-auto',
                  className,
                )}
              >
                <div className="contents ride-consume-top ride-consume-right ride-consume-bottom ride-consume-left ride-consume-keyboard">
                  {children}
                </div>
                {showCloseButton && (
                  <BaseDialog.Close
                    aria-label="Close"
                    className="absolute top-4 right-4 ride-pressable inline-flex size-8 items-center justify-center rounded-lg bg-glass-control text-muted-foreground hover:bg-glass-control-hover hover:text-foreground active:bg-glass-control-active focus-visible:ring-[3px] focus-visible:ring-ring/40 outline-none cursor-pointer"
                  >
                    <X className="size-4" />
                  </BaseDialog.Close>
                )}
              </m.div>
            </BaseDialog.Popup>
          </div>
        )}
      </AnimatePresence>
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
      className={cn('flex flex-col-reverse gap-3 sm:flex-row sm:justify-end pt-2', className)}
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
