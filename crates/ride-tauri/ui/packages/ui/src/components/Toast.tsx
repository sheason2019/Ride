import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode,
} from 'react';
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { cn } from '../lib/utils';
import { TOAST_MOTION } from '../motion';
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
  showToast: (
    message: string,
    severity?: ToastSeverity,
    action?: { label: string; onClick: () => void },
  ) => void;
}

const ToastContext = createContext<ToastContextValue>({
  showToast: () => {},
});

const MAX_VISIBLE_TOASTS = 3;
const AUTO_DISMISS_MS = 4000;

let nextToastId = 1;

export function ToastProvider({ children }: { children: ReactNode }) {
  const [toasts, setToasts] = useState<ToastItem[]>([]);
  const timersRef = useRef<Map<number, ReturnType<typeof setTimeout>>>(new Map());

  const clearTimer = useCallback((id: number) => {
    const timer = timersRef.current.get(id);
    if (timer !== undefined) {
      clearTimeout(timer);
      timersRef.current.delete(id);
    }
  }, []);

  const dismiss = useCallback(
    (id: number) => {
      clearTimer(id);
      setToasts((prev) => prev.filter((item) => item.id !== id));
    },
    [clearTimer],
  );

  useEffect(() => {
    const timers = timersRef.current;
    return () => {
      for (const timer of timers.values()) {
        clearTimeout(timer);
      }
      timers.clear();
    };
  }, []);

  const showToast = useCallback(
    (
      message: string,
      severity: ToastSeverity = 'info',
      action?: { label: string; onClick: () => void },
    ) => {
      const id = nextToastId++;
      setToasts((prev) => {
        const overflowCount = Math.max(0, prev.length + 1 - MAX_VISIBLE_TOASTS);
        for (let i = 0; i < overflowCount; i++) {
          clearTimer(prev[i].id);
        }
        return [
          ...prev.slice(overflowCount),
          { id, message, severity, actionLabel: action?.label, onAction: action?.onClick },
        ];
      });
      timersRef.current.set(
        id,
        setTimeout(() => dismiss(id), AUTO_DISMISS_MS),
      );
    },
    [clearTimer, dismiss],
  );

  return (
    <ToastContext.Provider value={{ showToast }}>
      {children}
      <div
        aria-live="polite"
        data-slot="toast-viewport"
        className="pointer-events-none fixed inset-x-0 top-[max(3rem,calc(var(--inset-top,0px)+0.75rem))] z-70 flex flex-col items-center gap-2 px-4"
      >
        <AnimatePresence mode="popLayout">
          {toasts.map((item) => (
            <Snackbar key={item.id} item={item} onDismiss={() => dismiss(item.id)} />
          ))}
        </AnimatePresence>
      </div>
    </ToastContext.Provider>
  );
}

export function useToast() {
  return useContext(ToastContext);
}

const SEVERITY_ICON: Record<ToastSeverity, { Icon: typeof Info; className: string }> = {
  info: { Icon: Info, className: 'text-info' },
  success: { Icon: CheckCircle2, className: 'text-success' },
  warning: { Icon: AlertTriangle, className: 'text-warning' },
  error: { Icon: AlertCircle, className: 'text-destructive' },
};

function usePrefersReducedMotion(): boolean {
  const [reduced, setReduced] = useState(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return false;
    return Boolean(window.matchMedia('(prefers-reduced-motion: reduce)')?.matches);
  });

  useEffect(() => {
    if (typeof window === 'undefined' || typeof window.matchMedia !== 'function') return;
    const mq = window.matchMedia('(prefers-reduced-motion: reduce)');
    if (!mq) return;
    const update = () => setReduced(Boolean(mq.matches));
    update();
    mq.addEventListener?.('change', update);
    return () => mq.removeEventListener?.('change', update);
  }, []);

  return reduced;
}

function Snackbar({ item, onDismiss }: { item: ToastItem; onDismiss: () => void }) {
  const shouldReduceMotion = usePrefersReducedMotion();
  const { Icon: SeverityIcon, className: iconClassName } = SEVERITY_ICON[item.severity];

  return (
    <m.div
      layout={!shouldReduceMotion}
      role="status"
      data-slot="toast"
      data-severity={item.severity}
      initial={shouldReduceMotion ? TOAST_MOTION.reduced.initial : TOAST_MOTION.initial}
      animate={shouldReduceMotion ? TOAST_MOTION.reduced.animate : TOAST_MOTION.animate}
      exit={shouldReduceMotion ? TOAST_MOTION.reduced.exit : TOAST_MOTION.exit}
      transition={shouldReduceMotion ? undefined : { layout: TOAST_MOTION.layout }}
      className={cn(
        'glass-pane-elevated pointer-events-auto flex min-h-10 w-fit max-w-[min(420px,calc(100vw-2rem))] items-center gap-2.5 rounded-2xl border-0 px-3.5 py-2 text-sm text-foreground',
      )}
    >
      <SeverityIcon size={16} aria-hidden="true" className={cn('shrink-0', iconClassName)} />
      <span className="min-w-0 flex-1 break-words leading-snug">{item.message}</span>
      <div className="inline-flex shrink-0 items-center gap-1">
        {item.actionLabel && item.onAction && (
          <button
            type="button"
            onClick={() => {
              item.onAction?.();
              onDismiss();
            }}
            className="cursor-pointer whitespace-nowrap rounded-lg px-2 py-1 text-xs font-medium text-primary hover:bg-primary/10"
          >
            {item.actionLabel}
          </button>
        )}
        <IconButton label="Dismiss" onClick={onDismiss} className="size-7 shrink-0">
          <X size={15} />
        </IconButton>
      </div>
    </m.div>
  );
}
