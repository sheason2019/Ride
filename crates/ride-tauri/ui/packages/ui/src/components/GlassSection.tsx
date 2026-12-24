import {
  forwardRef,
  type CSSProperties,
  type HTMLAttributes,
  type ReactNode,
} from 'react';
import { cn } from '../lib/utils';

export type GlassSectionVariant = 'card' | 'inset';

export interface GlassSectionProps extends HTMLAttributes<HTMLElement> {
  variant?: GlassSectionVariant;
  as?: 'section' | 'div';
}

export const GlassSection = forwardRef<HTMLElement, GlassSectionProps>(
  ({ variant = 'card', as, className, children, ...props }, ref) => {
    const isCard = variant === 'card';
    const cls = cn(
      'min-w-0 divide-y divide-glass-lead-line-subtle overflow-hidden',
      isCard
        ? 'glass-pane-card rounded-2xl'
        : 'rounded-xl border border-glass-lead-line-subtle',
      className,
    );
    if ((as ?? (isCard ? 'section' : 'div')) === 'div') {
      return (
        <div
          ref={ref as React.Ref<HTMLDivElement>}
          data-slot="glass-section"
          data-variant={variant}
          className={cls}
          {...props}
        >
          {children}
        </div>
      );
    }
    return (
      <section
        ref={ref}
        data-slot="glass-section"
        data-variant={variant}
        className={cls}
        {...props}
      >
        {children}
      </section>
    );
  },
);
GlassSection.displayName = 'GlassSection';

export interface GlassSectionHeaderProps {
  title: ReactNode;
  count?: ReactNode;
  badge?: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  compact?: boolean;
  headingAs?: 'h2' | 'h3' | 'div';
  className?: string;
}

export function GlassSectionHeader({
  title,
  count,
  badge,
  description,
  actions,
  compact = false,
  headingAs = 'h2',
  className,
}: GlassSectionHeaderProps) {
  const Heading = headingAs;
  return (
    <div
      data-slot="glass-section-header"
      className={cn(
        'flex min-w-0 flex-wrap items-center justify-between gap-x-3 gap-y-2',
        compact ? 'px-3.5 py-2.5' : 'px-4 py-3',
        className,
      )}
    >
      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Heading className="m-0 min-w-0 truncate text-sm font-medium text-foreground">
            {title}
          </Heading>
          {count !== undefined && count !== null && (
            <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
              {count}
            </span>
          )}
          {badge}
        </div>
        {description && (
          <p className="m-0 text-xs leading-relaxed text-muted-foreground">
            {description}
          </p>
        )}
      </div>
      {actions && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {actions}
        </div>
      )}
    </div>
  );
}

export interface GlassSectionEmptyProps {
  children: ReactNode;
  action?: ReactNode;
  compact?: boolean;
  className?: string;
}

export function GlassSectionEmpty({
  children,
  action,
  compact = false,
  className,
}: GlassSectionEmptyProps) {
  return (
    <div
      data-slot="glass-section-empty"
      className={cn(
        'flex flex-col items-center justify-center gap-3 px-4 text-center text-xs text-muted-foreground',
        compact ? 'py-5' : 'py-7',
        className,
      )}
    >
      <span>{children}</span>
      {action}
    </div>
  );
}

export interface GlassOutlineItem {
  key: string;
  label: ReactNode;
  active: boolean;
  dirty?: boolean;
  dirtyLabel?: string;
  testId?: string;
  dirtyTestId?: string;
  onSelect: () => void;
}

export interface GlassOutlineNavProps {
  ariaLabel: string;
  items: GlassOutlineItem[];
  stickyTop?: string;
  testId?: string;
  className?: string;
}

export function GlassOutlineNav({
  ariaLabel,
  items,
  stickyTop,
  testId,
  className,
}: GlassOutlineNavProps) {
  const style: CSSProperties | undefined = stickyTop ? { top: stickyTop } : undefined;
  return (
    <nav
      aria-label={ariaLabel}
      data-slot="glass-outline-nav"
      data-testid={testId}
      style={style}
      className={cn(
        'flex flex-col border-l border-glass-lead-line-subtle',
        className,
      )}
    >
      {items.map((item) => (
        <button
          key={item.key}
          type="button"
          data-testid={item.testId}
          aria-current={item.active ? 'location' : undefined}
          onClick={item.onSelect}
          className={cn(
            '-ml-px flex w-full cursor-pointer items-center justify-between gap-2 border-l-2 py-1.5 pl-3.5 pr-2 text-left text-sm transition-colors outline-none focus-visible:ring-2 focus-visible:ring-ring/40',
            item.active
              ? 'border-primary font-medium text-foreground'
              : 'border-transparent text-muted-foreground hover:text-foreground',
          )}
        >
          <span className="min-w-0 truncate">{item.label}</span>
          {item.dirty && (
            <span
              data-testid={item.dirtyTestId}
              aria-label={item.dirtyLabel}
              className="size-1.5 shrink-0 rounded-full bg-primary"
            />
          )}
        </button>
      ))}
    </nav>
  );
}
