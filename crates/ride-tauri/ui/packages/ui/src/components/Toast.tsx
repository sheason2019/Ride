import { createContext, useCallback, useContext, useState, type ReactNode } from 'react';
import { X } from 'lucide-react';
import { IconButton } from './IconButton';
import { Toaster } from './sonner';

export type ToastSeverity = 'info' | 'success' | 'warning' | 'error';

export interface ToastItem {
  id: number;
  message: string;
  severity: ToastSeverity;
  actionLabel?: string;
  onAction?: () => void;
}

interface ToastContextValue {
  showToast: (
    message: string,
    severity?: ToastSeverity,
    action?: { label: string; onClick: () => void },
  ) => void;
}

const ToastContext = createContext<ToastContextValue>({
  showToast: () => {},
});

let nextToastId = 1;

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);

  const dismiss = useCallback((id: number) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const showToast = useCallback(
    (
      message: string,
      severity: ToastSeverity = 'info',
      action?: { label: string; onClick: () => void },
    ) => {
      const id = nextToastId++;
      setToasts((prev) => [
        ...prev.slice(-2),
        { id, message, severity, actionLabel: action?.label, onAction: action?.onClick },
      ]);
      setTimeout(() => dismiss(id), 4000);
    },
    [dismiss],
  );

  return (
    <ToastContext.Provider value={{ showToast }}>
      {children}
      <Toaster />
      <div
        aria-live="polite"
        className="pointer-events-none fixed bottom-[calc(1rem+var(--inset-bottom,0px))] left-1/2 z-70 flex w-[min(520px,calc(100vw-2rem))] -translate-x-1/2 flex-col gap-2"
      >
        {toasts.map((item) => (
          <Snackbar key={item.id} item={item} onDismiss={() => dismiss(item.id)} />
        ))}
      </div>
    </ToastContext.Provider>
  );
}

export function useToast() {
  return useContext(ToastContext);
}

export function Snackbar({ item, onDismiss }: { item: ToastItem; onDismiss: () => void }) {
  const severityAccent =
    item.severity === 'error'
      ? 'border-destructive/40'
      : item.severity === 'warning'
        ? 'border-amber-500/35'
        : item.severity === 'success'
          ? 'border-emerald-500/35'
          : '';

  return (
    <div
      role="status"
      className={`glass-elevated pointer-events-auto flex min-h-11 max-w-[520px] items-center justify-between gap-3 rounded-2xl px-4 py-2 text-sm text-foreground ${severityAccent}`}
    >
      <span className="flex-1">{item.message}</span>
      <div className="inline-flex items-center gap-1">
        {item.actionLabel && item.onAction && (
          <button
            type="button"
            onClick={() => {
              item.onAction?.();
              onDismiss();
            }}
            className="rounded-lg px-2 py-1 text-xs font-medium text-primary hover:bg-primary/10 cursor-pointer"
          >
            {item.actionLabel}
          </button>
        )}
        <IconButton label="Dismiss" onClick={onDismiss} className="size-7">
          <X size={15} />
        </IconButton>
      </div>
    </div>
  );
}
