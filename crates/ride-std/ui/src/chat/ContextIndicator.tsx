import { useState } from 'react';
import { Minimize2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Popover, PopoverContent, PopoverTrigger, cn } from '@ride/ui';
import type { TokenMeter } from '../shared/types';

export interface ContextIndicatorProps {
  usage?: TokenMeter | null;
  fallbackWindow?: number | null;
  busy?: boolean;
  onCompact?: () => Promise<void>;
}

const RING_RADIUS = 7;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

function formatTokens(n: number): string {
  const safe = Math.max(0, Math.floor(n));
  if (safe >= 1_000_000) {
    const frac = Math.floor((safe % 1_000_000) / 100_000);
    return frac === 0
      ? `${Math.floor(safe / 1_000_000)}M`
      : `${Math.floor(safe / 1_000_000)}.${frac}M`;
  }
  if (safe >= 1_000) {
    const frac = Math.floor((safe % 1_000) / 100);
    return frac === 0 ? `${Math.floor(safe / 1_000)}k` : `${Math.floor(safe / 1_000)}.${frac}k`;
  }
  return String(safe);
}

export function ContextIndicator({
  usage,
  fallbackWindow,
  busy = false,
  onCompact,
}: ContextIndicatorProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);

  const contextTokens = usage?.context_tokens ?? 0;
  const contextWindow =
    (usage?.context_window && usage.context_window > 0 ? usage.context_window : null) ??
    (fallbackWindow && fallbackWindow > 0 ? fallbackWindow : null);

  if (contextWindow === null && contextTokens === 0) {
    return null;
  }

  const ratio = contextWindow ? Math.min(1, Math.max(0, contextTokens / contextWindow)) : 0;
  const percentLabel = contextWindow
    ? contextTokens > 0 && ratio < 0.01
      ? '<1%'
      : `${Math.round(ratio * 100)}%`
    : null;
  const visualRatio = contextWindow ? (contextTokens > 0 ? Math.max(0.04, ratio) : 0) : 0;
  const dashOffset = RING_CIRCUMFERENCE * (1 - visualRatio);

  const ringColorClass =
    ratio >= 0.9
      ? 'text-destructive'
      : ratio >= 0.75
        ? 'text-amber-500'
        : contextTokens > 0
          ? 'text-primary'
          : 'text-muted-foreground';
  const barColorClass =
    ratio >= 0.9
      ? 'bg-destructive'
      : ratio >= 0.75
        ? 'bg-amber-500'
        : contextTokens > 0
          ? 'bg-primary'
          : 'bg-muted-foreground/40';

  const freeTokens = contextWindow !== null ? Math.max(0, contextWindow - contextTokens) : null;
  const inputTokens = usage?.input_tokens ?? 0;
  const outputTokens = usage?.output_tokens ?? 0;
  const cacheReadTokens = usage?.cache_read_tokens ?? 0;
  const cacheWriteTokens = usage?.cache_write_tokens ?? 0;
  const hasSessionUsage =
    inputTokens > 0 || outputTokens > 0 || cacheReadTokens > 0 || cacheWriteTokens > 0;
  const promptTotal = inputTokens + cacheReadTokens + cacheWriteTokens;
  const cacheHitRate =
    cacheReadTokens > 0 && promptTotal > 0 ? ((cacheReadTokens * 100) / promptTotal).toFixed(1) : null;

  const summaryText = contextWindow
    ? t('contextOfWindow', {
        used: formatTokens(contextTokens),
        total: formatTokens(contextWindow),
      })
    : t('contextTokensOnly', { used: formatTokens(contextTokens) });

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={
          <button
            type="button"
            data-testid="context-indicator-trigger"
            aria-label={`${t('contextWindow')}: ${summaryText}`}
            title={`${t('contextWindow')} · ${summaryText}`}
            className="ride-pressable inline-flex size-8 cursor-pointer items-center justify-center rounded-full bg-glass-control/60 transition-colors outline-none hover:bg-glass-control-hover focus-visible:ring-[3px] focus-visible:ring-ring/40"
          >
            <svg
              width="18"
              height="18"
              viewBox="0 0 20 20"
              aria-hidden="true"
              className={ringColorClass}
            >
              <circle
                cx="10"
                cy="10"
                r={RING_RADIUS}
                fill="none"
                stroke="currentColor"
                strokeWidth="2.2"
                className="opacity-20"
              />
              {visualRatio > 0 && (
                <circle
                  cx="10"
                  cy="10"
                  r={RING_RADIUS}
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.2"
                  strokeLinecap="round"
                  strokeDasharray={RING_CIRCUMFERENCE}
                  strokeDashoffset={dashOffset}
                  transform="rotate(-90 10 10)"
                />
              )}
            </svg>
          </button>
        }
      />
      <PopoverContent
        surface="drawer"
        side="top"
        align="end"
        sideOffset={8}
        data-testid="context-indicator-popover"
        className="w-76 p-3.5"
      >
        <div className="flex flex-col gap-2">
          <div className="text-xs font-medium text-muted-foreground">{t('contextWindow')}</div>
          <div className="flex items-baseline justify-between gap-2">
            <span className="text-sm font-semibold text-foreground">
              {percentLabel
                ? t('contextUsedPercent', { percent: percentLabel })
                : formatTokens(contextTokens)}
            </span>
            <span className="text-xs text-muted-foreground tabular-nums">{summaryText}</span>
          </div>
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted/60">
            <div
              className={cn('h-full rounded-full transition-[width] duration-200', barColorClass)}
              style={{
                width: `${Math.round(ratio * 100)}%`,
                minWidth: contextTokens > 0 && ratio > 0 ? '4px' : undefined,
              }}
            />
          </div>
          <div className="flex flex-col gap-1.5 pt-0.5 text-xs">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-2 text-foreground/85">
                <span aria-hidden="true" className={cn('size-2 rounded-full', barColorClass)} />
                <span>{t('contextUsed')}</span>
              </span>
              <span className="font-medium text-foreground tabular-nums">
                {formatTokens(contextTokens)}
              </span>
            </div>
            {freeTokens !== null && (
              <div className="flex items-center justify-between gap-2">
                <span className="inline-flex items-center gap-2 text-muted-foreground">
                  <span
                    aria-hidden="true"
                    className="size-2 rounded-full border border-muted-foreground/60"
                  />
                  <span>{t('contextFree')}</span>
                </span>
                <span className="text-muted-foreground tabular-nums">{formatTokens(freeTokens)}</span>
              </div>
            )}
          </div>
        </div>

        {hasSessionUsage && (
          <div className="mt-3 flex flex-col gap-1.5 border-t border-glass-lead-line-subtle pt-2.5 text-xs">
            <div className="font-medium text-muted-foreground">{t('sessionUsage')}</div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-foreground/80">{t('contextInput')}</span>
              <span className="text-foreground tabular-nums">{formatTokens(inputTokens)}</span>
            </div>
            <div className="flex items-center justify-between gap-2">
              <span className="text-foreground/80">{t('contextOutput')}</span>
              <span className="text-foreground tabular-nums">{formatTokens(outputTokens)}</span>
            </div>
            {cacheReadTokens > 0 && (
              <div className="flex items-center justify-between gap-2">
                <span className="text-foreground/80">
                  {t('contextCacheRead')}
                  {cacheHitRate ? ` (${cacheHitRate}%)` : ''}
                </span>
                <span className="text-foreground tabular-nums">{formatTokens(cacheReadTokens)}</span>
              </div>
            )}
            {cacheWriteTokens > 0 && (
              <div className="flex items-center justify-between gap-2">
                <span className="text-foreground/80">{t('contextCacheWrite')}</span>
                <span className="text-foreground tabular-nums">{formatTokens(cacheWriteTokens)}</span>
              </div>
            )}
          </div>
        )}

        {onCompact && contextTokens > 0 && (
          <div className="mt-3 border-t border-glass-lead-line-subtle pt-2.5">
            <Button
              variant="tonal"
              size="xs"
              disabled={busy}
              data-testid="context-compact-btn"
              className="w-full justify-center"
              onClick={() => {
                setOpen(false);
                void onCompact();
              }}
            >
              <Minimize2 size={13} />
              <span>{t('compactContext')}</span>
            </Button>
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}
