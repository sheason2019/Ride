import type { ReactNode } from 'react';
import { ChevronDown } from 'lucide-react';
import { TopFab } from '@ride/ui';

export interface TopFabPrimaryAction {
  actionId: string;
  label: string;
  icon: ReactNode;
  onClick: () => void;
}

export interface TopFabBarProps {
  /** Left slot: the MorphNavDrawer trigger/panel subtree. */
  drawer: ReactNode;
  title: string;
  titleActionLabel?: string;
  onTitleClick?: () => void;
  primaryAction?: TopFabPrimaryAction | null;
}

export function TopFabBar({
  drawer,
  title,
  titleActionLabel,
  onTitleClick,
  primaryAction,
}: TopFabBarProps) {

  return (
    <div
      data-testid="top-fab-bar"
      className="pointer-events-none absolute inset-x-0 top-0 z-40 flex items-start gap-[var(--ride-top-bar-gap,8px)] transition-opacity duration-150"
      style={{
        paddingTop: 'calc(var(--ride-top-bar-offset, var(--ride-top-bar-pad, 12px)) + var(--inset-top, 0px))',
        paddingLeft: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-left, 0px))',
        paddingRight: 'calc(var(--ride-top-bar-pad, 12px) + var(--inset-right, 0px))',
      }}
    >
      <div className="relative shrink-0">
        <div
          data-testid="top-fab-left-slot"
          aria-hidden="true"
          className="pointer-events-none h-[var(--ride-top-fab-size,48px)] w-[var(--ride-top-fab-size,48px)]"
        />
        {drawer}
      </div>

      <div className="flex min-w-0 flex-1 justify-center">
        {onTitleClick ? (
          <TopFab
            shape="capsule"
            label={titleActionLabel ?? title}
            data-testid="top-fab-title"
            onClick={onTitleClick}
            className="pointer-events-auto"
          >
            <span className="min-w-0 truncate">{title}</span>
            <ChevronDown size={14} aria-hidden="true" className="opacity-60" />
          </TopFab>
        ) : (
          <TopFab shape="capsule" interactive={false} label={title} data-testid="top-fab-title">
            <span className="min-w-0 truncate">{title}</span>
          </TopFab>
        )}
      </div>

      <div className="flex min-w-[var(--ride-top-fab-size,48px)] shrink-0 justify-end">
        {primaryAction && (
          <TopFab
            shape="round"
            label={primaryAction.label}
            data-testid="top-fab-action"
            data-action-id={primaryAction.actionId}
            onClick={primaryAction.onClick}
            className="pointer-events-auto"
          >
            {primaryAction.icon}
          </TopFab>
        )}
      </div>
    </div>
  );
}
