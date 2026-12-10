import { useEffect, useState } from 'react';
import { Check, Copy } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, LinearProgress, ProgressRing } from '@ride/ui';
import type { BundleSyncState, HostFailure } from '@ride/sdk';
import { formatFailureSummary } from '../../state/hostFailure';
import { StatusMosaicPane } from './StatusMosaicPane';

export interface SyncProgressSummary {
  label: string;
  value: number | null;
}

export function DaemonStatusStrip({
  booting,
  ready,
  url,
  remoteUrl,
  error,
  bundleSync,
  syncProgress,
  actionBusy,
  selectedDaemonKey,
  onRetryBoot,
  onRetrySync,
  onSwitchToLocal,
}: {
  booting: boolean;
  ready: boolean;
  url: string;
  remoteUrl: string;
  error: HostFailure | null;
  bundleSync: BundleSyncState;
  syncProgress: SyncProgressSummary | null;
  actionBusy: boolean;
  selectedDaemonKey: string;
  onRetryBoot: () => Promise<void>;
  onRetrySync: () => Promise<void>;
  onSwitchToLocal: () => Promise<void>;
}) {
  const { t } = useTranslation();
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    setDetailsOpen(false);
  }, [selectedDaemonKey, bundleSync.phase, ready]);

  const detailsText = error
    ? [
        `code: ${error.code}`,
        error.status != null ? `status: ${error.status}` : null,
        url ? `daemon: ${url}` : null,
        error.detail ? `detail: ${error.detail}` : null,
        `message: ${error.message}`,
      ]
        .filter(Boolean)
        .join('\n')
    : '';

  const copyErrorDetails = async () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard && detailsText) {
      await navigator.clipboard.writeText(detailsText);
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  if (!ready && booting) {
    return (
      <div
        data-testid="daemon-status-banner"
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
        title={t('daemonDisconnectedTitle')}
        subtitle={error ? formatFailureSummary(t, error) : null}
        detailsOpen={detailsOpen}
        detailContent={detailsText}
        detailFooter={
          <div className="mt-1.5 flex justify-end">
            <Button
              variant="ghost"
              size="xs"
              className="h-6 rounded-md px-2 text-[11px]"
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
                variant="ghost"
                size="xs"
                data-testid="daemon-details-toggle"
                className="h-7 rounded-lg px-2.5 text-xs text-foreground/85 hover:text-foreground"
                onClick={() => setDetailsOpen((v) => !v)}
              >
                {t('technicalDetails')}
              </Button>
            )}
            {remoteUrl && (
              <Button
                variant="ghost"
                size="xs"
                disabled={actionBusy}
                className="h-7 rounded-lg px-2.5 text-xs text-foreground/80 hover:text-foreground"
                onClick={() => void onSwitchToLocal()}
              >
                {t('daemonUseLocal')}
              </Button>
            )}
            <Button
              variant="outline"
              size="xs"
              disabled={actionBusy}
              className="h-7 rounded-lg px-2.5 text-xs"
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
        data-testid="daemon-status-banner"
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

  if (bundleSync.phase === 'error') {
    return (
      <StatusMosaicPane
        tone="rose"
        title={t('bundleSyncFailed')}
        detailsOpen={detailsOpen}
        detailTestId="daemon-sync-detail"
        detailContent={bundleSync.message}
        actions={
          <>
            <Button
              variant="ghost"
              size="xs"
              data-testid="daemon-details-toggle"
              className="h-7 rounded-lg px-2.5 text-xs text-foreground/85 hover:text-foreground"
              onClick={() => setDetailsOpen((v) => !v)}
            >
              {t('technicalDetails')}
            </Button>
            <Button
              variant="ghost"
              size="xs"
              disabled={actionBusy}
              className="h-7 rounded-lg px-2.5 text-xs text-foreground/85 hover:text-foreground"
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
