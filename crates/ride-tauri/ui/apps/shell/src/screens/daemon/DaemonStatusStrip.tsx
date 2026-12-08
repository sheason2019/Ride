import { type ReactNode, useEffect, useState } from 'react';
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

function StatusMosaicPane({
  tone,
  title,
  subtitle,
  actions,
  detailsOpen,
  detailTestId,
  detailContent,
  detailFooter,
}: {
  tone: 'amber' | 'rose';
  title: string;
  subtitle?: string | null;
  actions: ReactNode;
  detailsOpen?: boolean;
  detailTestId?: string;
  detailContent?: string;
  detailFooter?: ReactNode;
}) {
  const isRose = tone === 'rose';
  return (
    <div
      data-testid="daemon-status-banner"
      className={
        isRose
          ? 'glass-mosaic-rose flex flex-col gap-2.5 px-4 py-3'
          : 'glass-mosaic-amber flex flex-col gap-2.5 px-4 py-3'
      }
    >
      <div className="flex items-start gap-2.5 text-[13px] leading-snug text-foreground">
        <AlertCircle
          size={15}
          className={
            isRose
              ? 'mt-0.5 shrink-0 text-rose-600 dark:text-rose-400'
              : 'mt-0.5 shrink-0 text-amber-600 dark:text-amber-400'
          }
        />
        <div className="min-w-0 flex-1">
          <div className="font-medium leading-relaxed">{title}</div>
          {subtitle && (
            <div className="mt-0.5 text-xs leading-relaxed text-foreground/75">{subtitle}</div>
          )}
        </div>
      </div>

      <div className="flex flex-wrap items-center justify-end gap-1.5">{actions}</div>

      <AnimatePresence initial={false}>
        {detailsOpen && detailContent && (
          <m.div
            key="daemon-status-detail"
            data-testid={detailTestId}
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: 'auto', opacity: 1, transition: SPRING_DISCLOSURE.enter }}
            exit={{ height: 0, opacity: 0, transition: SPRING_DISCLOSURE.exit }}
            className="overflow-hidden"
          >
            <div
              className={
                isRose
                  ? 'border-t border-rose-500/20 pt-2.5 text-xs'
                  : 'border-t border-amber-500/20 pt-2.5 text-xs'
              }
            >
              <pre className="m-0 max-h-32 overflow-auto font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
                {detailContent}
              </pre>
              {detailFooter}
            </div>
          </m.div>
        )}
      </AnimatePresence>
    </div>
  );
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
        className="glass-mosaic-cobalt flex flex-col gap-2 px-4 py-3"
      >
        <div className="flex items-center gap-2.5 text-[13px] font-medium text-foreground">
          <ProgressRing size={14} label={t('startingRide')} />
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
                className="h-7 rounded-lg px-2.5 text-xs text-foreground/75 hover:text-foreground"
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
            <ProgressRing size={14} label={syncProgress.label} />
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
    const isAbiMismatch = /abi|mismatch|version|client/i.test(bundleSync.message);
    return (
      <StatusMosaicPane
        tone={isAbiMismatch ? 'amber' : 'rose'}
        title={isAbiMismatch ? t('daemonIncompatibleEngineTitle') : t('bundleSyncFailed')}
        detailsOpen={detailsOpen}
        detailTestId="daemon-sync-detail"
        detailContent={bundleSync.message}
        actions={
          <>
            <Button
              variant="ghost"
              size="xs"
              data-testid="daemon-details-toggle"
              className="h-7 rounded-lg px-2.5 text-xs text-foreground/75 hover:text-foreground"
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
          </>
        }
      />
    );
  }

  const stripTitle = rideStdBundle?.pending.length
    ? t('daemonPendingEngineTitle')
    : rideStdBundle && !rideStdBundle.enabled
      ? t('daemonDisabledEngineTitle')
      : t('daemonMissingEngineTitle');

  return (
    <StatusMosaicPane
      tone="amber"
      title={stripTitle}
      actions={
        <>
          <Button
            variant="ghost"
            size="xs"
            disabled={actionBusy}
            className="h-7 rounded-lg px-2.5 text-xs text-foreground/80 hover:text-foreground"
            onClick={() => void onRetrySync()}
          >
            {t('retrySync')}
          </Button>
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
        </>
      }
    />
  );
}
