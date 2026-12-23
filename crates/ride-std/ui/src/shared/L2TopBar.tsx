import type { CSSProperties, ReactNode } from 'react';
import { ArrowLeft } from 'lucide-react';
import { TopFab } from '@ride/ui';

export interface L2TopBarProps {
  title: string;
  /** Optional click handler making the center title capsule an interactive button. */
  onTitleClick?: () => void;
  /** Accessible label for the interactive title capsule (defaults to `title`). */
  titleActionLabel?: string;
  /** Optional trailing adornment inside the title capsule. */
  titleTrailing?: ReactNode;
  /** Custom left control (e.g. a corner drawer); omit when using `onBack`. */
  left?: ReactNode;
  /** Renders a standard round `←` Back FAB on the left when provided. */
  onBack?: () => void;
  backLabel?: string;
  /** Optional right control (e.g. Models `+` / `Save` TopFab). Omit when a
   *  right-hand MorphDrawer is mounted separately; the spacer keeps the
   *  center title capsule optically centered. */
  right?: ReactNode;
}

const TOP_OFFSET_EXPR =
  'calc(var(--ride-top-bar-offset, calc(var(--ride-chrome-top, 72px) - var(--ride-top-fab-size, 48px) - var(--ride-top-bar-pad, 12px))) + var(--inset-top, 0px))';

export function L2TopBar({
  title,
  onTitleClick,
  titleActionLabel,
  titleTrailing,
  left,
  onBack,
  backLabel = 'Back',
  right,
}: L2TopBarProps) {
  return (
    <header
      data-testid="l2-top-bar"
      className="pointer-events-none fixed inset-x-0 top-0 z-30 flex items-start gap-[var(--ride-top-bar-gap,8px)]"
      style={
        {
          paddingTop: TOP_OFFSET_EXPR,
          paddingLeft: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-left, 0px))',
          paddingRight: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-right, 0px))',
        } as CSSProperties
      }
    >
      <div className="flex min-h-[var(--ride-top-fab-size,48px)] min-w-[var(--ride-top-fab-size,48px)] shrink-0 items-center justify-start">
        {left ??
          (onBack ? (
            <TopFab
              shape="round"
              label={backLabel}
              data-testid="top-fab-back"
              onClick={onBack}
            >
              <ArrowLeft size={20} strokeWidth={1.75} />
            </TopFab>
          ) : null)}
      </div>

      <div className="pointer-events-none flex min-h-[var(--ride-top-fab-size,48px)] min-w-0 flex-1 items-center justify-center px-1">
        {onTitleClick ? (
          <TopFab
            shape="capsule"
            interactive
            label={titleActionLabel ?? title}
            title={titleActionLabel ?? title}
            data-testid="top-fab-title"
            className="gap-1.5"
            onClick={onTitleClick}
          >
            <span className="min-w-0 truncate">{title}</span>
            {titleTrailing}
          </TopFab>
        ) : (
          <TopFab
            shape="capsule"
            interactive={false}
            label={title}
            data-testid="top-fab-title"
          >
            <span className="min-w-0 truncate select-text">{title}</span>
          </TopFab>
        )}
      </div>

      <div className="flex min-h-[var(--ride-top-fab-size,48px)] min-w-[var(--ride-top-fab-size,48px)] shrink-0 items-center justify-end">
        {right ?? null}
      </div>
    </header>
  );
}
