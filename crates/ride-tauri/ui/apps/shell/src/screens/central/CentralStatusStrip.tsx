import { useEffect, useRef, useState } from 'react';
import { Check, Copy } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, LinearProgress, ProgressRing, cn } from '@ride/ui';
import type { ModuleSyncState, HostFailure } from '../../state/hostTypes';
import { formatFailureSummary } from '../../state/hostFailure';
import { StatusMosaicPane } from './StatusMosaicPane';

export interface SyncProgressSummary {
  label: string;
  value: number | null;
}

export type StatusDotTone = 'green' | 'amber' | 'amber-pulse' | 'slate';

export function CentralStatusDot({ tone }: { tone: StatusDotTone }) {
  return (
    <span className="relative inline-flex size-1.5 shrink-0 items-center justify-center">
      {tone === 'amber-pulse' && (
        <span
          aria-hidden="true"
          className="ride-status-pulse absolute inset-0 rounded-full bg-amber-500"
        />
      )}
      <span
        aria-hidden="true"
        className={cn(
          'relative size-1.5 rounded-full',
          tone === 'green' && 'bg-emerald-500',
          (tone === 'amber' || tone === 'amber-pulse') && 'bg-amber-500',
          tone === 'slate' && 'bg-slate-400 dark:bg-slate-500',
        )}
      />
    </span>
  );
}

export function computeSyncProgress(
  moduleSync: ModuleSyncState,
  t: (key: string, opts?: Record<string, unknown>) => string,
): SyncProgressSummary | null {
  switch (moduleSync.phase) {
    case 'connecting':
      return { label: t('moduleSyncConnecting'), value: null };
    case 'fetching_manifest':
      return { label: t('moduleSyncFetchingManifest'), value: null };
    case 'downloading': {
      const value =
        moduleSync.bytes_total > 0
          ? Math.round((moduleSync.bytes_done / moduleSync.bytes_total) * 100)
          : moduleSync.total > 0
            ? Math.round((moduleSync.completed / moduleSync.total) * 100)
            : null;
      return {
        label: t('moduleSyncDownloading', {
          current: moduleSync.current,
          completed: moduleSync.completed,
          total: moduleSync.total,
        }),
        value,
      };
    }
    case 'mounting': {
      const value =
        moduleSync.total > 0
          ? Math.round((moduleSync.completed / moduleSync.total) * 100)
          : null;
      return {
        label: t('moduleSyncMounting', {
          current: moduleSync.current,
          completed: moduleSync.completed,
          total: moduleSync.total,
        }),
        value,
      };
    }
    default:
      return null;
  }
}

export function CentralStatusStrip({
  booting,
  ready,
  url,
  remoteUrl,
  error,
  moduleSync,
  syncProgress,
  actionBusy,
  selectedCentralKey,
  onRetryBoot,
  onRetrySync,
  onSwitchToLocal,
}: {
  booting: boolean;
  ready: boolean;
  url: string;
  remoteUrl: string;
  error: HostFailure | null;
  moduleSync: ModuleSyncState;
  syncProgress: SyncProgressSummary | null;
  actionBusy: boolean;
  selectedCentralKey: string;
  onRetryBoot: () => Promise<void>;
  onRetrySync: () => Promise<void>;
  onSwitchToLocal: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    setDetailsOpen(false);
  }, [selectedCentralKey, moduleSync.phase, ready]);

  const detailsText = error
    ? [
        `code: ${error.code}`,
        url ? `central: ${url}` : null,
        error.detail ? `detail: ${error.detail}` : null,
        `message: ${error.message}`,
      ]
        .filter(Boolean)
        .join('\n')
    : '';

  const copyErrorDetails = async () => {
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard && detailsText) {
        await navigator.clipboard.writeText(detailsText);
      }
      setCopied(true);
      if (copyTimerRef.current !== null) {
        clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = setTimeout(() => {
        copyTimerRef.current = null;
        setCopied(false);
      }, 1800);
    } catch {
      setCopied(false);
    }
  };

  if (!ready && booting) {
    return (
      <div
        data-testid="central-status-banner"
        className="glass-mosaic-cobalt flex flex-col gap-2 px-4 py-3"
      >
        <div className="flex items-center gap-2.5 text-[13px] font-medium text-foreground">
          <ProgressRing size={14} label={t('startingRide')} className="text-primary" />
          <span>{t('startingRide')}</span>
        </div>
        <LinearProgress value={null} label={t('startingRide')} />
      </div>
    );
  }

  if (!ready) {
    return (
      <StatusMosaicPane
        tone={error ? 'rose' : 'amber'}
        title={t('centralDisconnectedTitle')}
        subtitle={error ? formatFailureSummary(t, error) : null}
        detailsOpen={detailsOpen}
        detailContent={detailsText}
        detailFooter={
          <div className="mt-1.5 flex justify-end">
            <Button
              variant="tonal"
              size="sm"
              leadingIcon={copied ? <Check size={12} /> : <Copy size={12} />}
              onClick={() => void copyErrorDetails()}
            >
              {copied ? t('errorDetailsCopied') : t('copyErrorDetails')}
            </Button>
          </div>
        }
        actions={
          <>
            {detailsText && (
              <Button
                variant="tonal"
                size="sm"
                data-testid="central-details-toggle"
                className="text-foreground/85"
                onClick={() => setDetailsOpen((v) => !v)}
              >
                {t('technicalDetails')}
              </Button>
            )}
            {remoteUrl && (
              <Button
                variant="tonal"
                size="sm"
                disabled={actionBusy}
                className="text-foreground/80"
                onClick={() => void onSwitchToLocal()}
              >
                {t('centralUseLocal')}
              </Button>
            )}
            <Button
              variant="cobalt"
              size="sm"
              disabled={actionBusy}
              onClick={() => void onRetryBoot()}
            >
              {t('retry')}
            </Button>
          </>
        }
      />
    );
  }

  if (syncProgress) {
    return (
      <div
        data-testid="central-status-banner"
        className="glass-mosaic-cobalt flex flex-col gap-2 px-4 py-3"
      >
        <div className="flex items-center justify-between gap-2 text-[13px]">
          <div className="flex min-w-0 items-center gap-2 font-medium text-foreground">
            <ProgressRing size={14} label={syncProgress.label} className="text-primary" />
            <span className="leading-snug">{syncProgress.label}</span>
          </div>
          {syncProgress.value !== null && (
            <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
              {syncProgress.value}%
            </span>
          )}
        </div>
        <LinearProgress value={syncProgress.value} label={syncProgress.label} />
      </div>
    );
  }

  if (moduleSync.phase === 'error') {
    return (
      <StatusMosaicPane
        tone="rose"
        title={t('moduleSyncFailed')}
        detailsOpen={detailsOpen}
        detailTestId="central-sync-detail"
        detailContent={moduleSync.message}
        actions={
          <>
            <Button
              variant="tonal"
              size="sm"
              data-testid="central-details-toggle"
              className="text-foreground/85"
              onClick={() => setDetailsOpen((v) => !v)}
            >
              {t('technicalDetails')}
            </Button>
            <Button
              variant="tonal"
              size="sm"
              disabled={actionBusy}
              className="text-foreground/85"
              onClick={() => void onRetrySync()}
            >
              {t('retrySync')}
            </Button>
          </>
        }
      />
    );
  }

  return null;
}
