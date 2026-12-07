import { createContext, useCallback, useContext, useState, type ReactNode } from 'react';
import { X } from 'lucide-react';
import { IconButton } from './IconButton';

export type ToastSeverity = 'info' | 'success' | 'warning' | 'error';

export interface ToastItem {
  id: number;
  message: string;
  severity: ToastSeverity;
  actionLabel?: string;
  onAction?: () => void;
}

interface ToastContextValue {
  showToast: (message: string, severity?: ToastSeverity, action?: { label: string; onClick: () => void }) => void;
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
    (message: string, severity: ToastSeverity = 'info', action?: { label: string; onClick: () => void }) => {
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
      <div
        aria-live="polite"
        style={{
          position: 'fixed',
          bottom: 'calc(16px + var(--inset-bottom, 0px))',
          left: '50%',
          transform: 'translateX(-50%)',
          zIndex: 70,
          display: 'flex',
          flexDirection: 'column',
          gap: '8px',
          width: 'min(520px, calc(100vw - 32px))',
          pointerEvents: 'none',
        }}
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
  return (
    <div role="status" className="m3-snackbar" style={{ pointerEvents: 'auto' }}>
      <span style={{ flex: 1 }}>{item.message}</span>
      <div style={{ display: 'inline-flex', alignItems: 'center', gap: '4px' }}>
        {item.actionLabel && item.onAction && (
          <button
            type="button"
            onClick={() => {
              item.onAction?.();
              onDismiss();
            }}
            className="m3-btn m3-interactive"
            data-variant="text"
            data-size="xs"
            style={{ color: 'var(--md-sys-color-inverse-primary)' }}
          >
            {item.actionLabel}
          </button>
        )}
        <IconButton
          label="Dismiss"
          onClick={onDismiss}
          style={{ color: 'var(--md-sys-color-inverse-on-surface)' }}
        >
          <X size={16} />
        </IconButton>
      </div>
    </div>
  );
}
