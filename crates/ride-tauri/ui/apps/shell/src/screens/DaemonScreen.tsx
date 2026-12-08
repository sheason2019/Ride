import { useMemo, useState } from 'react';
import {
  ArrowRight,
  ArrowUpCircle,
  Check,
  CheckCircle2,
  Copy,
  Info,
  Package,
  RefreshCw,
  Server,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type {
  BundleSyncState,
  BundleView,
  DaemonEntry,
  HostFailure,
  SyncedUiModule,
} from '@ride/sdk';
import { Badge, Button, Card, LinearProgress, ProgressRing, useToast } from '@ride/ui';
import { DaemonConnectionsPanel } from '../components/DaemonConnectionsPanel';
import { BundlesTab } from '../modules/settings/BundlesTab';
import { formatFailureSummary } from '../state/hostFailure';
import type { HostBridge } from '../state/hostBridge';

export interface DaemonScreenProps {
  bridge: HostBridge;
  booting: boolean;
  ready: boolean;
  engineReady: boolean;
  url: string;
  remoteUrl: string;
  daemons: DaemonEntry[];
  bundles: BundleView[];
  uiModules: SyncedUiModule[];
  bundleSync: BundleSyncState;
  error: HostFailure | null;
  onRetryBoot: () => Promise<void>;
  onRetrySync: () => Promise<void>;
  onReconnectDaemon: () => Promise<void>;
  onSwitchDaemon: (url: string, secret?: string | null) => Promise<HostFailure | null>;
  onForgetDaemon: (url: string) => Promise<void>;
  onRefreshBundles: () => Promise<void>;
  onOpenChat: () => void;
}

export function DaemonScreen({
  bridge,
  booting,
  ready,
  engineReady,
  url,
  remoteUrl,
  daemons,
  bundles,
  uiModules,
  bundleSync,
  error,
  onRetryBoot,
  onRetrySync,
  onReconnectDaemon,
  onSwitchDaemon,
  onForgetDaemon,
  onRefreshBundles,
  onOpenChat,
}: DaemonScreenProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [actionBusy, setActionBusy] = useState(false);
  const [copied, setCopied] = useState(false);

  const rideStdBundle = useMemo(
    () =>
      bundles.find((b) => b.name === 'ride-std' || b.modules.includes('ride-std-client')) ?? null,
    [bundles],
  );

  const syncProgress = useMemo(() => {
    switch (bundleSync.phase) {
      case 'connecting':
        return { label: t('bundleSyncConnecting'), value: null as number | null };
      case 'fetching_manifest':
        return { label: t('bundleSyncFetchingManifest'), value: null as number | null };
      case 'downloading': {
        const value =
          bundleSync.bytes_total > 0
            ? Math.round((bundleSync.bytes_done / bundleSync.bytes_total) * 100)
            : bundleSync.total > 0
              ? Math.round((bundleSync.completed / bundleSync.total) * 100)
              : null;
        return {
          label: t('bundleSyncDownloading', {
            current: bundleSync.current,
            completed: bundleSync.completed,
            total: bundleSync.total,
          }),
          value,
        };
      }
      case 'mounting': {
        const value =
          bundleSync.total > 0
            ? Math.round((bundleSync.completed / bundleSync.total) * 100)
            : null;
        return {
          label: t('bundleSyncMounting', {
            current: bundleSync.current,
            completed: bundleSync.completed,
            total: bundleSync.total,
          }),
          value,
        };
      }
      default:
        return null;
    }
  }, [bundleSync, t]);

  const headerBadge = useMemo(() => {
    if (!ready) {
      return {
        label: booting ? t('bundleSyncConnecting') : t('daemonStatusDisconnected'),
        variant: 'secondary' as const,
      };
    }
    if (engineReady) {
      return { label: t('daemonStatusReady'), variant: 'success' as const };
    }
    if (bundleSync.phase === 'error') {
      return { label: t('daemonStatusNeedsUpdate'), variant: 'warning' as const };
    }
    if (syncProgress) {
      return { label: t('daemonStatusSyncing'), variant: 'glass' as const };
    }
    return { label: t('daemonStatusNeedsEngine'), variant: 'glass' as const };
  }, [ready, booting, engineReady, bundleSync.phase, syncProgress, t]);

  const runAction = async (task: () => Promise<void>) => {
    if (actionBusy) return;
    setActionBusy(true);
    try {
      await task();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setActionBusy(false);
    }
  };

  const handleEnableEngineBundle = () => {
    if (!rideStdBundle) return;
    const target = rideStdBundle;
    void runAction(async () => {
      const approved = Array.from(new Set([...target.approved, ...target.pending]));
      await bridge.bundleSetEnabled(target.name, true, approved);
      showToast(t('bundleEnabledNotice', { name: target.name }), 'success');
      await onRefreshBundles();
    });
  };

  const handleUpgradeEngineBundle = () => {
    if (!rideStdBundle || !bridge.bundleUpgrade) return;
    const target = rideStdBundle;
    void runAction(async () => {
      const report = await bridge.bundleUpgrade!(target.name, target.approved);
      if (report?.warnings?.some((w) => w.includes('up to date'))) {
        showToast(t('bundleAlreadyUpToDate', { name: target.name }), 'info');
      } else {
        showToast(t('bundleUpgradedNotice', { name: target.name }), 'success');
      }
      await onRefreshBundles();
    });
  };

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

  const renderStatusBanner = () => {
    if (!ready) {
      if (booting) {
        return (
          <Card variant="glass" data-testid="daemon-status-banner" className="flex flex-col gap-3 p-5">
            <div className="flex items-center gap-3">
              <ProgressRing size={20} label={t('startingRide')} />
              <div className="text-sm font-medium text-foreground">{t('startingRide')}</div>
            </div>
            <LinearProgress value={null} label={t('startingRide')} />
          </Card>
        );
      }

      return (
        <Card variant="glass" data-testid="daemon-status-banner" className="flex flex-col gap-3.5 p-5">
          <div className="flex items-start gap-3">
            <div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-amber-500/12 text-amber-600 dark:text-amber-400">
              <Server size={18} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-sm font-semibold text-foreground">
                {t('daemonDisconnectedTitle')}
              </div>
              <p className="mt-1 mb-0 text-sm text-muted-foreground">
                {t('daemonDisconnectedDescription')}
              </p>
              {error && (
                <p className="mt-1.5 mb-0 text-xs text-muted-foreground">
                  {formatFailureSummary(t, error)}
                </p>
              )}
            </div>
          </div>

          {detailsText && (
            <details className="rounded-xl border border-border/60 bg-background/40 px-3 py-2 text-xs">
              <summary className="cursor-pointer font-medium text-muted-foreground select-none">
                {t('technicalDetails')}
              </summary>
              <pre className="mt-2 mb-2 max-h-36 overflow-auto font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
                {detailsText}
              </pre>
              <Button
                variant="ghost"
                size="xs"
                leadingIcon={copied ? <Check size={14} /> : <Copy size={14} />}
                onClick={() => void copyErrorDetails()}
              >
                {copied ? t('errorDetailsCopied') : t('copyErrorDetails')}
              </Button>
            </details>
          )}

          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="filled"
              size="sm"
              disabled={actionBusy}
              leadingIcon={<RefreshCw size={14} />}
              onClick={() => void runAction(onRetryBoot)}
            >
              {t('retry')}
            </Button>
            {remoteUrl && (
              <Button
                variant="tonal"
                size="sm"
                disabled={actionBusy}
                onClick={() =>
                  void runAction(async () => {
                    await onSwitchDaemon('', null);
                  })
                }
              >
                {t('daemonUseLocal')}
              </Button>
            )}
          </div>
        </Card>
      );
    }

    if (engineReady) {
      const activeModulesCount = uiModules.length || bundles.filter((b) => b.enabled).length;
      return (
        <Card variant="glass" data-testid="daemon-status-banner" className="flex flex-wrap items-center justify-between gap-3 p-5">
          <div className="flex items-start gap-3">
            <div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-emerald-500/12 text-emerald-600 dark:text-emerald-400">
              <CheckCircle2 size={18} />
            </div>
            <div>
              <div className="text-sm font-semibold text-foreground">{t('engineReadyTitle')}</div>
              <div className="mt-0.5 text-xs text-muted-foreground">
                {t('engineReadySubtitle', { url, modules: activeModulesCount })}
              </div>
            </div>
          </div>
          <Button
            variant="filled"
            size="sm"
            data-testid="daemon-go-chat-btn"
            onClick={onOpenChat}
          >
            <span>{t('goToChat')}</span>
            <ArrowRight size={14} />
          </Button>
        </Card>
      );
    }

    if (syncProgress) {
      return (
        <Card variant="glass" data-testid="daemon-status-banner" className="flex flex-col gap-3 p-5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2.5">
              <div className="flex size-9 items-center justify-center rounded-xl bg-primary/12 text-primary">
                <Package size={18} />
              </div>
              <div>
                <div className="text-sm font-semibold text-foreground">{t('bundleSyncTitle')}</div>
                <div className="text-xs text-muted-foreground">{syncProgress.label}</div>
              </div>
            </div>
            {syncProgress.value !== null && (
              <Badge variant="glass" className="tabular-nums">
                {syncProgress.value}%
              </Badge>
            )}
          </div>
          <LinearProgress value={syncProgress.value} label={syncProgress.label} />
        </Card>
      );
    }

    if (bundleSync.phase === 'error') {
      const isAbiOrVersionMismatch = /abi|mismatch|version|client/i.test(bundleSync.message);
      return (
        <Card variant="glass" data-testid="daemon-status-banner" className="flex flex-col gap-3.5 p-5">
          <div className="flex items-start gap-3">
            <div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-amber-500/12 text-amber-600 dark:text-amber-400">
              <Info size={18} />
            </div>
            <div className="min-w-0 flex-1">
              <div className="text-sm font-semibold text-foreground">
                {isAbiOrVersionMismatch
                  ? t('daemonIncompatibleEngineTitle')
                  : t('bundleSyncFailed')}
              </div>
              <p className="mt-1 mb-0 text-sm text-muted-foreground">
                {t('daemonIncompatibleEngineDescription')}
              </p>
            </div>
          </div>

          <details className="rounded-xl border border-border/60 bg-background/40 px-3 py-2 text-xs">
            <summary className="cursor-pointer font-medium text-muted-foreground select-none">
              {t('technicalDetails')}
            </summary>
            <div
              data-testid="daemon-sync-detail"
              className="mt-2 font-mono text-xs leading-relaxed break-words text-foreground/85"
            >
              {bundleSync.message}
            </div>
          </details>

          <div className="flex flex-wrap items-center gap-2">
            {rideStdBundle && bridge.bundleUpgrade && (
              <Button
                variant="filled"
                size="sm"
                data-testid="daemon-upgrade-engine-btn"
                disabled={actionBusy}
                leadingIcon={<ArrowUpCircle size={14} />}
                onClick={handleUpgradeEngineBundle}
              >
                {t('daemonUpgradeEngine')}
              </Button>
            )}
            <Button
              variant="tonal"
              size="sm"
              disabled={actionBusy}
              leadingIcon={<RefreshCw size={14} />}
              onClick={() => void runAction(onRetrySync)}
            >
              {t('retrySync')}
            </Button>
          </div>
        </Card>
      );
    }

    // Connected, ready: true, engineReady: false (no ride-std or disabled/pending)
    const bannerTitle = rideStdBundle?.pending.length
      ? t('daemonPendingEngineTitle')
      : rideStdBundle && !rideStdBundle.enabled
        ? t('daemonDisabledEngineTitle')
        : t('daemonMissingEngineTitle');

    const bannerDescription = rideStdBundle?.pending.length
      ? t('daemonPendingEngineDescription')
      : rideStdBundle && !rideStdBundle.enabled
        ? t('daemonDisabledEngineDescription')
        : t('daemonMissingEngineDescription');

    return (
      <Card variant="glass" data-testid="daemon-status-banner" className="flex flex-col gap-3.5 p-5">
        <div className="flex items-start gap-3">
          <div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-primary/12 text-primary">
            <Info size={18} />
          </div>
          <div className="min-w-0 flex-1">
            <div className="text-sm font-semibold text-foreground">{bannerTitle}</div>
            <p className="mt-1 mb-0 text-sm text-muted-foreground">{bannerDescription}</p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {rideStdBundle && (!rideStdBundle.enabled || rideStdBundle.pending.length > 0) && (
            <Button
              variant="filled"
              size="sm"
              disabled={actionBusy}
              onClick={handleEnableEngineBundle}
            >
              {t('bundleApproveAndEnable')}
            </Button>
          )}
          <Button
            variant="tonal"
            size="sm"
            disabled={actionBusy}
            leadingIcon={<RefreshCw size={14} />}
            onClick={() => void runAction(onRetrySync)}
          >
            {t('retrySync')}
          </Button>
        </div>
      </Card>
    );
  };

  return (
    <div data-testid="daemon-screen" className="min-h-0 flex-1 overflow-y-auto p-4 sm:p-6">
      <div className="mx-auto flex w-full max-w-[760px] flex-col gap-5">
        {/* Page Header */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h1 className="m-0 text-xl font-semibold tracking-tight text-foreground">
              {t('daemonPageTitle')}
            </h1>
            <p className="mt-1 mb-0 text-xs text-muted-foreground">
              {t('daemonPageDescription')}
            </p>
          </div>
          <Badge variant={headerBadge.variant} data-testid="daemon-status-badge">
            {headerBadge.label}
          </Badge>
        </div>

        {/* Calm Status Banner */}
        {renderStatusBanner()}

        {/* Daemon Connections */}
        <Card variant="glass" data-testid="daemon-connections-card" className="flex flex-col gap-3.5 p-5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <div className="text-sm font-semibold text-foreground">
                {t('daemonConnectionsTitle')}
              </div>
              <div className="mt-0.5 text-xs text-muted-foreground">
                {url ? <span className="font-mono">{url}</span> : t('daemonConnectionsDescription')}
              </div>
            </div>
            <Button
              variant="glass"
              size="xs"
              disabled={actionBusy}
              leadingIcon={<RefreshCw size={13} />}
              onClick={() => void runAction(onReconnectDaemon)}
            >
              {t('daemonReconnect')}
            </Button>
          </div>

          <DaemonConnectionsPanel
            currentRemoteUrl={remoteUrl}
            daemons={daemons}
            onSwitch={onSwitchDaemon}
            onForget={onForgetDaemon}
          />
        </Card>

        {/* Installed Bundles & Install Actions */}
        {ready ? (
          <BundlesTab
            bridge={bridge}
            bundles={bundles}
            uiModules={uiModules}
            onRefreshBundles={onRefreshBundles}
          />
        ) : (
          <Card variant="glass" className="p-5 text-sm text-muted-foreground">
            {t('daemonConnectBundlesHint')}
          </Card>
        )}
      </div>
    </div>
  );
}
