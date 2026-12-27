import {
  createContext,
  useCallback,
  useContext,
  useId,
  useState,
  type ButtonHTMLAttributes,
  type HTMLAttributes,
  type ReactNode,
} from 'react';
import { AnimatePresence, useIsPresent } from 'motion/react';
import * as m from 'motion/react-m';
import { usePrefersReducedMotion } from '../hooks/usePrefersReducedMotion';
import { SPRING_DISCLOSURE } from '../lib/motion';
import { cn } from '../lib/utils';

interface CollapsibleContextValue {
  open: boolean;
  disabled: boolean;
  panelId: string;
  onOpenChange: (next: boolean) => void;
}

const CollapsibleContext = createContext<CollapsibleContextValue | null>(null);

export interface CollapsibleProps extends Omit<HTMLAttributes<HTMLDivElement>, 'onChange'> {
  open?: boolean;
  defaultOpen?: boolean;
  disabled?: boolean;
  onOpenChange?: (open: boolean) => void;
}

export function Collapsible({
  open: controlledOpen,
  defaultOpen = false,
  disabled = false,
  onOpenChange,
  className,
  children,
  ...props
}: CollapsibleProps) {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(defaultOpen);
  const isControlled = controlledOpen !== undefined;
  const open = isControlled ? controlledOpen : uncontrolledOpen;
  const panelId = useId();

  const handleOpenChange = useCallback(
    (next: boolean) => {
      if (disabled) return;
      if (!isControlled) {
        setUncontrolledOpen(next);
      }
      onOpenChange?.(next);
    },
    [disabled, isControlled, onOpenChange],
  );

  return (
    <CollapsibleContext.Provider
      value={{ open, disabled, panelId, onOpenChange: handleOpenChange }}
    >
      <div
        data-slot="collapsible"
        data-state={open ? 'open' : 'closed'}
        data-open={open ? '' : undefined}
        data-closed={!open ? '' : undefined}
        className={cn(className)}
        {...props}
      >
        {children}
      </div>
    </CollapsibleContext.Provider>
  );
}

export type CollapsibleTriggerProps = ButtonHTMLAttributes<HTMLButtonElement>;

export function CollapsibleTrigger({
  className,
  disabled: propDisabled,
  onClick,
  ...props
}: CollapsibleTriggerProps) {
  const ctx = useContext(CollapsibleContext);
  const open = ctx?.open ?? false;
  const disabled = Boolean(propDisabled ?? ctx?.disabled);

  return (
    <button
      type="button"
      data-slot="collapsible-trigger"
      data-state={open ? 'open' : 'closed'}
      data-panel-open={open ? '' : undefined}
      aria-expanded={open}
      aria-controls={ctx?.panelId}
      disabled={disabled}
      onClick={(e) => {
        onClick?.(e);
        if (!e.defaultPrevented && !disabled) {
          ctx?.onOpenChange(!open);
        }
      }}
      className={cn(className)}
      {...props}
    />
  );
}

export interface CollapsibleContentProps {
  /** Overrides context `open` when used standalone with a custom trigger header. */
  open?: boolean;
  /** Play the expand transition even if `open` is true on first mount (e.g. newly added accordion row). */
  animateInitialOpen?: boolean;
  id?: string;
  className?: string;
  'data-testid'?: string;
  children?: ReactNode;
}

function CollapsibleMotionBody({
  id,
  className,
  testId,
  reduced,
  children,
}: {
  id?: string;
  className?: string;
  testId?: string;
  reduced: boolean;
  children?: ReactNode;
}) {
  const isPresent = useIsPresent();
  const enterTransition = reduced ? { duration: 0 } : SPRING_DISCLOSURE.enter;
  const exitTransition = reduced ? { duration: 0 } : SPRING_DISCLOSURE.exit;

  return (
    <m.div
      id={id}
      data-slot="collapsible-content"
      data-testid={testId}
      data-state={isPresent ? 'open' : 'closed'}
      aria-hidden={!isPresent || undefined}
      inert={!isPresent || undefined}
      initial={reduced ? { opacity: 0 } : { height: 0, opacity: 0 }}
      animate={
        reduced
          ? { opacity: 1, transition: enterTransition }
          : { height: 'auto', opacity: 1, transition: enterTransition }
      }
      exit={
        reduced
          ? { opacity: 0, transition: exitTransition }
          : { height: 0, opacity: 0, transition: exitTransition }
      }
      className={cn('overflow-hidden', className)}
    >
      {children}
    </m.div>
  );
}

export function CollapsibleContent({
  open: openProp,
  animateInitialOpen = false,
  id,
  className,
  'data-testid': testId,
  children,
}: CollapsibleContentProps) {
  const ctx = useContext(CollapsibleContext);
  const isOpen = openProp ?? ctx?.open ?? false;
  const reduced = usePrefersReducedMotion();

  return (
    <AnimatePresence initial={animateInitialOpen}>
      {isOpen && (
        <CollapsibleMotionBody
          key="collapsible-body"
          id={id ?? ctx?.panelId}
          testId={testId}
          reduced={reduced}
          className={className}
        >
          {children}
        </CollapsibleMotionBody>
      )}
    </AnimatePresence>
  );
}
