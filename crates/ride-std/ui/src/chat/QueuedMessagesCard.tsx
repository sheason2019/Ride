import { useState, type ReactNode } from 'react';
import { ArrowRight, ChevronDown, Pencil, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { CollapsibleContent, Tooltip, TooltipContent, TooltipTrigger, cn } from '@ride/ui';
import { ResolvedMediaImg } from '../shared/useMediaUrl';
import type { InboxDraft } from '../shared/types';

export interface QueuedMessagesCardProps {
  agentId: string | null;
  items: InboxDraft[];
  onSendNow: (item: InboxDraft, index: number) => Promise<void>;
  onEdit: (item: InboxDraft, index: number) => Promise<void>;
  onDelete: (item: InboxDraft, index: number) => Promise<void>;
  onPreviewImage?: (src: string, alt?: string) => void;
}

function QueueRowActionButton({
  label,
  testId,
  disabled,
  danger = false,
  onClick,
  children,
}: {
  label: string;
  testId: string;
  disabled: boolean;
  danger?: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <Tooltip>
      <TooltipTrigger
        render={
          <button
            type="button"
            aria-label={label}
            data-testid={testId}
            disabled={disabled}
            onClick={onClick}
            className={cn(
              'ride-pressable inline-flex size-7 cursor-pointer items-center justify-center rounded-lg text-muted-foreground outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40 disabled:pointer-events-none disabled:opacity-45',
              danger
                ? 'hover:bg-destructive/12 hover:text-destructive active:bg-destructive/20'
                : 'hover:bg-glass-control-hover hover:text-foreground active:bg-glass-control-active',
            )}
          >
            {children}
          </button>
        }
      />
      <TooltipContent>{label}</TooltipContent>
    </Tooltip>
  );
}

/**
 * Antigravity-style collapsible Queued Messages card floating above the
 * Composer whenever follow-up prompts are waiting on the active turn.
 */
export function QueuedMessagesCard({
  agentId,
  items,
  onSendNow,
  onEdit,
  onDelete,
  onPreviewImage,
}: QueuedMessagesCardProps) {
  const { t } = useTranslation();
  const [collapsed, setCollapsed] = useState(false);
  const [pendingKey, setPendingKey] = useState<string | null>(null);

  if (items.length === 0) return null;

  const runAction = async (key: string, action: () => Promise<void>) => {
    if (pendingKey !== null) return;
    setPendingKey(key);
    try {
      await action();
    } finally {
      setPendingKey(null);
    }
  };

  return (
    <div
      data-testid="composer-inbox"
      className="glass-pane-card mx-auto mb-2 w-full max-w-[760px] overflow-hidden rounded-2xl"
    >
      <button
        type="button"
        data-testid="inbox-collapse-toggle"
        aria-expanded={!collapsed}
        onClick={() => setCollapsed((v) => !v)}
        className="flex w-full cursor-pointer items-center justify-between gap-2 px-3.5 py-2 text-left outline-none select-none transition-colors hover:bg-glass-row-hover focus-visible:ring-[3px] focus-visible:ring-ring/40"
      >
        <div className="flex min-w-0 flex-1 items-center gap-2">
          <span className="shrink-0 text-xs font-medium text-muted-foreground">
            {t('queuedMessagesTitle')}
          </span>
          <span
            data-testid="inbox-count-badge"
            className="inline-flex h-[18px] min-w-[18px] shrink-0 items-center justify-center rounded-full bg-glass-control px-1.5 font-mono text-[11px] font-medium text-foreground/85 tabular-nums"
          >
            {items.length}
          </span>
          <span className="min-w-0 truncate text-xs text-muted-foreground/75">
            {t('queuedMessagesHint')}
          </span>
        </div>
        <ChevronDown
          size={15}
          aria-hidden="true"
          className={cn(
            'shrink-0 text-muted-foreground transition-transform duration-200 ease-[var(--ease-out-quint)] motion-reduce:transition-none',
            collapsed && '-rotate-90',
          )}
        />
      </button>

      <CollapsibleContent open={!collapsed}>
        <div
          data-testid="inbox-list"
          className="flex max-h-48 flex-col gap-1.5 overflow-y-auto px-3.5 pb-2.5"
        >
          {items.map((item, idx) => {
            const key = item.id ?? `${idx}-${item.text.slice(0, 16)}`;
            const bodyText = (item.text || item.display_text || '').trim();
            const thumbHandle = item.media[0] ?? null;
            const busyRow = pendingKey !== null;

            return (
              <div
                key={key}
                data-testid={`inbox-item-${idx}`}
                className="flex items-center gap-2.5 rounded-lg py-0.5"
              >
                {thumbHandle && (
                  <div className="relative shrink-0">
                    <ResolvedMediaImg
                      scope={agentId}
                      handle={thumbHandle}
                      alt=""
                      onClickResolved={
                        onPreviewImage ? (src) => onPreviewImage(src, '') : undefined
                      }
                      className={cn(
                        'h-7 w-9 rounded-md border border-glass-lead-line-subtle object-cover',
                        onPreviewImage ? 'cursor-zoom-in' : 'cursor-default',
                      )}
                    />
                    {item.media.length > 1 && (
                      <span className="pointer-events-none absolute -right-1 -bottom-1 rounded bg-background/90 px-1 text-[10px] font-medium text-foreground shadow-xs tabular-nums">
                        +{item.media.length - 1}
                      </span>
                    )}
                  </div>
                )}

                <div className="min-w-0 flex-1">
                  {bodyText ? (
                    <p className="m-0 line-clamp-2 text-[13.5px] leading-[1.42] text-foreground break-words">
                      {bodyText}
                    </p>
                  ) : (
                    <p className="m-0 text-xs text-muted-foreground">
                      {t('inboxImagesOnly', { count: item.media.length })}
                    </p>
                  )}
                </div>

                <div className="flex shrink-0 items-center gap-0.5">
                  <QueueRowActionButton
                    label={t('queuedSendNow')}
                    testId={`inbox-send-now-${idx}`}
                    disabled={busyRow}
                    onClick={() => void runAction(`send:${key}`, () => onSendNow(item, idx))}
                  >
                    <ArrowRight size={14} />
                  </QueueRowActionButton>
                  <QueueRowActionButton
                    label={t('edit')}
                    testId={`inbox-edit-${idx}`}
                    disabled={busyRow}
                    onClick={() => void runAction(`edit:${key}`, () => onEdit(item, idx))}
                  >
                    <Pencil size={13.5} />
                  </QueueRowActionButton>
                  <QueueRowActionButton
                    label={t('delete')}
                    testId={`inbox-delete-${idx}`}
                    disabled={busyRow}
                    danger
                    onClick={() => void runAction(`delete:${key}`, () => onDelete(item, idx))}
                  >
                    <Trash2 size={13.5} />
                  </QueueRowActionButton>
                </div>
              </div>
            );
          })}
        </div>
      </CollapsibleContent>
    </div>
  );
}
