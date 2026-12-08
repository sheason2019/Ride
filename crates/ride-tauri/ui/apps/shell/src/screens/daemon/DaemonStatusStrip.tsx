import { useEffect, useState } from 'react';
import { AlertCircle, Check, Copy } from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import { Button, LinearProgress, ProgressRing, SPRING_DISCLOSURE } from '@ride/ui';
import type { BundleSyncState, BundleView, HostFailure } from '@ride/sdk';
import { formatFailureSummary } from '../../state/hostFailure';

export interface SyncProgressSummary {
  label: string;
  value: number | null;
}

export function DaemonStatusStrip({
  booting,
  ready,
  engineReady,
  url,
  remoteUrl,
  error,
  bundleSync,
  syncProgress,
  rideStdBundle,
  canUpgrade,
  actionBusy,
  selectedDaemonKey,
  onRetryBoot,
  onRetrySync,
  onSwitchToLocal,
  onEnableEngineBundle,
  onUpgradeEngineBundle,
  onOpenInstallBar,
}: {
  booting: boolean;
  ready: boolean;
  engineReady: boolean;
  url: string;
  remoteUrl: string;
  error: HostFailure | null;
  bundleSync: BundleSyncState;
  syncProgress: SyncProgressSummary | null;
  rideStdBundle: BundleView | null;
  canUpgrade: boolean;
  actionBusy: boolean;
  selectedDaemonKey: string;
  onRetryBoot: () => Promise<void>;
  onRetrySync: () => Promise<void>;
  onSwitchToLocal: () => Promise<void>;
  onEnableEngineBundle: () => void;
  onUpgradeEngineBundle: () => void;
  onOpenInstallBar: () => void;
}) {
  const { t } = useTranslation();
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    setDetailsOpen(false);
  }, [selectedDaemonKey, bundleSync.phase, ready]);

  if (ready && engineReady) return null;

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
        className="glass-pane-cobalt flex flex-col gap-2 rounded-xl px-3.5 py-2.5"
      >
        <div className="flex items-center gap-2.5 text-xs font-medium text-foreground">
          <ProgressRing size={14} label={t('startingRide')} />
          <span>{t('startingRide')}</span>
        </div>
        <LinearProgress value={null} label={t('startingRide')} />
      </div>
    );
  }

  if (!ready) {
    const hasError = Boolean(error);
    return (
      <div
        data-testid="daemon-status-banner"
        className={
          hasError
            ? 'glass-pane-rose flex flex-col gap-2 rounded-xl px-3.5 py-2'
            : 'glass-pane-amber flex flex-col gap-2 rounded-xl px-3.5 py-2'
        }
      >
        <div className="flex min-h-[24px] flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-1 items-center gap-2 text-xs text-foreground">
            <AlertCircle
              size={14}
              className={
                hasError
                  ? 'shrink-0 text-rose-600 dark:text-rose-400'
                  : 'shrink-0 text-amber-600 dark:text-amber-400'
              }
            />
            <span className="truncate font-medium">{t('daemonDisconnectedTitle')}</span>
            {error && (
              <span className="hidden truncate text-muted-foreground sm:inline">
                · {formatFailureSummary(t, error)}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {detailsText && (
              <Button
                variant="ghost"
                size="xs"
                data-testid="daemon-details-toggle"
                className="h-7 rounded-lg px-2 text-xs text-muted-foreground hover:text-foreground"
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
                className="h-7 rounded-lg px-2 text-xs"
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
          </div>
        </div>
        <AnimatePresence initial={false}>
          {detailsOpen && detailsText && (
            <m.div
              initial={{ opacity: 0, y: -4 }}
              animate={{ opacity: 1, y: 0, transition: SPRING_DISCLOSURE.enter }}
              exit={{ opacity: 0, y: -4, transition: SPRING_DISCLOSURE.exit }}
              className="border-t border-amber-500/20 pt-2 text-xs"
            >
              <pre className="m-0 max-h-32 overflow-auto font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
                {detailsText}
              </pre>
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
            </m.div>
          )}
        </AnimatePresence>
      </div>
    );
  }

  if (syncProgress) {
    return (
      <div
        data-testid="daemon-status-banner"
        className="glass-pane-cobalt flex flex-col gap-2 rounded-xl px-3.5 py-2.5"
      >
        <div className="flex items-center justify-between gap-2 text-xs">
          <div className="flex min-w-0 items-center gap-2 font-medium text-foreground">
            <ProgressRing size={14} label={syncProgress.label} />
            <span className="truncate">{syncProgress.label}</span>
          </div>
          {syncProgress.value !== null && (
            <span className="font-mono text-[11px] text-muted-foreground tabular-nums">
              {syncProgress.value}%
            </span>
          )}
        </div>
        <LinearProgress value={syncProgress.value} label={syncProgress.label} />
      </div>
    );
  }

  if (bundleSync.phase === 'error') {
    const isAbiMismatch = /abi|mismatch|version|client/i.test(bundleSync.message);
    return (
      <div
        data-testid="daemon-status-banner"
        className={
          isAbiMismatch
            ? 'glass-pane-amber flex flex-col gap-2 rounded-xl px-3.5 py-2'
            : 'glass-pane-rose flex flex-col gap-2 rounded-xl px-3.5 py-2'
        }
      >
        <div className="flex min-h-[24px] flex-wrap items-center justify-between gap-2">
          <div className="flex min-w-0 flex-1 items-center gap-2 text-xs text-foreground">
            <AlertCircle
              size={14}
              className={
                isAbiMismatch
                  ? 'shrink-0 text-amber-600 dark:text-amber-400'
                  : 'shrink-0 text-rose-600 dark:text-rose-400'
              }
            />
            <span className="truncate font-medium">
              {isAbiMismatch ? t('daemonIncompatibleEngineTitle') : t('bundleSyncFailed')}
            </span>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              variant="ghost"
              size="xs"
              data-testid="daemon-details-toggle"
              className="h-7 rounded-lg px-2 text-xs text-muted-foreground hover:text-foreground"
              onClick={() => setDetailsOpen((v) => !v)}
            >
              {t('technicalDetails')}
            </Button>
            <Button
              variant="ghost"
              size="xs"
              disabled={actionBusy}
              className="h-7 rounded-lg px-2 text-xs"
              onClick={() => void onRetrySync()}
            >
              {t('retrySync')}
            </Button>
            {rideStdBundle && canUpgrade && (
              <Button
                variant="outline"
                size="xs"
                data-testid="daemon-upgrade-engine-btn"
                disabled={actionBusy}
                className="h-7 rounded-lg px-2.5 text-xs"
                onClick={onUpgradeEngineBundle}
              >
                {t('daemonUpgradeEngine')}
              </Button>
            )}
          </div>
        </div>
        <AnimatePresence initial={false}>
          {detailsOpen && (
            <m.div
              data-testid="daemon-sync-detail"
              initial={{ opacity: 0, y: -4 }}
              animate={{ opacity: 1, y: 0, transition: SPRING_DISCLOSURE.enter }}
              exit={{ opacity: 0, y: -4, transition: SPRING_DISCLOSURE.exit }}
              className="border-t border-amber-500/20 pt-2 font-mono text-[11px] leading-relaxed break-words text-foreground/85"
            >
              {bundleSync.message}
            </m.div>
          )}
        </AnimatePresence>
      </div>
    );
  }

  const stripTitle = rideStdBundle?.pending.length
    ? t('daemonPendingEngineTitle')
    : rideStdBundle && !rideStdBundle.enabled
      ? t('daemonDisabledEngineTitle')
      : t('daemonMissingEngineTitle');

  return (
    <div
      data-testid="daemon-status-banner"
      className="glass-pane-amber flex min-h-[40px] flex-wrap items-center justify-between gap-2 rounded-xl px-3.5 py-2"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2 text-xs font-medium text-foreground">
        <AlertCircle size={14} className="shrink-0 text-amber-600 dark:text-amber-400" />
        <span className="truncate">{stripTitle}</span>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        {rideStdBundle && (!rideStdBundle.enabled || rideStdBundle.pending.length > 0) ? (
          <Button
            variant="outline"
            size="xs"
            disabled={actionBusy}
            className="h-7 rounded-lg px-2.5 text-xs"
            onClick={onEnableEngineBundle}
          >
            {t('bundleApproveAndEnable')}
          </Button>
        ) : (
          <Button
            variant="outline"
            size="xs"
            className="h-7 rounded-lg px-2.5 text-xs"
            onClick={onOpenInstallBar}
          >
            {t('bundleInstallTrigger')}
          </Button>
        )}
        <Button
          variant="ghost"
          size="xs"
          disabled={actionBusy}
          className="h-7 rounded-lg px-2 text-xs text-muted-foreground hover:text-foreground"
          onClick={() => void onRetrySync()}
        >
          {t('retrySync')}
        </Button>
      </div>
    </div>
  );
}
