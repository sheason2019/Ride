import type { TFunction } from 'i18next';
import { AlertCircle, CheckCircle2, Download, ExternalLink, RefreshCw, ShieldAlert } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  GlassSection,
  GlassSectionHeader,
  LinearProgress,
  ProgressRing,
  SlidingPill,
  cn,
  formatCjkSpacing,
  useSlidingPill,
} from '@ride/ui';
import type { BuildInfoSnapshot, HostFailure, UpdateChannel } from '../../state/hostTypes';
import type { AppUpdaterController } from '../../state/useAppUpdater';

function parsePrNumberFromVersion(version?: string | null): number | null {
  if (!version) return null;
  const match = /-pr\.(\d+)(?:\.|$)/i.exec(version.trim());
  if (!match) return null;
  const parsed = Number.parseInt(match[1], 10);
  return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return '0 B';
  if (bytes < 1024) return `${Math.round(bytes)} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(2)} GB`;
}

function formatUpdateError(t: TFunction, err: HostFailure): string {
  switch (err.code) {
    case 'update_readonly_location':
      return t('updateErrorReadonlyLocation');
    case 'update_signature_invalid':
      return t('updateErrorSignatureInvalid');
    case 'update_checksum_mismatch':
      return t('updateErrorChecksumMismatch');
    case 'update_network':
      return t('updateErrorNetwork', { message: err.message });
    default:
      return err.message || t('updateErrorGeneric');
  }
}

function UpdateChannelToggle({
  value,
  disabled,
  onChange,
}: {
  value: UpdateChannel;
  disabled: boolean;
  onChange: (next: UpdateChannel) => void;
}) {
  const { t } = useTranslation();
  const options: ReadonlyArray<{ value: UpdateChannel; label: string }> = [
    { value: 'stable', label: t('updateChannelStable') },
    { value: 'beta', label: t('updateChannelBeta') },
  ];
  const { containerRef, pill, refFor, reduced } = useSlidingPill(value, 'stable,beta');

  return (
    <div
      ref={containerRef}
      role="radiogroup"
      aria-label={t('updateChannelLabel')}
      data-testid="about-update-channel-group"
      className={cn(
        'relative grid w-40 grid-cols-2 gap-0.5 rounded-lg bg-glass-control p-0',
        disabled && 'opacity-60',
      )}
    >
      {pill && (
        <SlidingPill
          pill={pill}
          reduced={reduced}
          className="rounded-lg bg-glass-control-selected shadow-2xs"
        />
      )}
      {options.map((opt) => {
        const selected = value === opt.value;
        return (
          <button
            key={opt.value}
            ref={refFor(opt.value)}
            type="button"
            role="radio"
            aria-checked={selected}
            disabled={disabled}
            data-testid={`about-update-channel-${opt.value}`}
            onClick={() => onChange(opt.value)}
            className={cn(
              'ride-pressable relative z-10 inline-flex h-7 items-center justify-center rounded-md px-2 text-xs font-medium outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-ring/50 disabled:cursor-not-allowed',
              selected ? 'text-foreground' : 'text-muted-foreground hover:text-foreground',
            )}
          >
            <span className="truncate">{opt.label}</span>
          </button>
        );
      })}
    </div>
  );
}

export function AppUpdateSection({
  updater,
  peer,
}: {
  updater: AppUpdaterController;
  peer?: BuildInfoSnapshot | null;
}) {
  const { t } = useTranslation();
  if (!updater.supported) return null;

  const { phase, busy, channel, result, progress, error, availableVersion } = updater;
  const effectiveFlavor = result?.flavor ?? peer?.flavor;
  const effectiveVersion = result?.current_version ?? peer?.version;
  const prNumber = result?.pr_number ?? parsePrNumberFromVersion(effectiveVersion);
  const isDebugFlavor = effectiveFlavor === 'debug';
  const isPrFlavor = effectiveFlavor === 'dev' || channel === 'pr' || prNumber !== null;
  const releasePageUrl = result?.release_page_url ?? 'https://github.com/sheason2019/Ride/releases';

  const percent =
    progress && progress.bytesTotal && progress.bytesTotal > 0
      ? Math.min(100, Math.round((progress.bytesDone / progress.bytesTotal) * 100))
      : null;

  const isProgressPhase =
    phase === 'downloading' ||
    phase === 'verifying' ||
    phase === 'installing' ||
    phase === 'restarting';

  let statusLine = t('updateStatusIdle');
  if (isDebugFlavor) {
    statusLine = t('updateStatusDebugDisabled');
  } else if (phase === 'checking') {
    statusLine = t('updateStatusChecking');
  } else if (phase === 'up_to_date') {
    statusLine = t('updateStatusUpToDate');
  } else if (phase === 'available' && availableVersion) {
    statusLine = formatCjkSpacing(t('updateStatusAvailable', { version: availableVersion }));
  } else if (phase === 'unsupported') {
    statusLine = result?.version
      ? formatCjkSpacing(t('updateStatusUnsupportedVersion', { version: result.version }))
      : t('updateStatusUnsupported');
  } else if (phase === 'downloading') {
    if (progress && progress.bytesTotal && progress.bytesTotal > 0) {
      statusLine = formatCjkSpacing(
        t('updateStatusDownloadingProgress', {
          done: formatBytes(progress.bytesDone),
          total: formatBytes(progress.bytesTotal),
          percent: percent ?? 0,
        }),
      );
    } else if (progress && progress.bytesDone > 0) {
      statusLine = formatCjkSpacing(
        t('updateStatusDownloadingBytes', { done: formatBytes(progress.bytesDone) }),
      );
    } else {
      statusLine = t('updateStatusDownloading');
    }
  } else if (phase === 'verifying') {
    statusLine = t('updateStatusVerifying');
  } else if (phase === 'installing') {
    statusLine = t('updateStatusInstalling');
  } else if (phase === 'restarting') {
    statusLine = t('updateStatusRestarting');
  } else if (phase === 'android_permission_required') {
    statusLine = t('updateStatusAndroidPermission');
  } else if (phase === 'android_installer_started') {
    statusLine = t('updateStatusAndroidInstallerStarted');
  } else if (phase === 'error') {
    statusLine = t('updateStatusFailed');
  }

  return (
    <GlassSection variant="card" data-testid="about-update-section">
      <GlassSectionHeader
        title={t('updateSectionTitle')}
        actions={
          availableVersion ? (
            <Badge
              variant="default"
              data-testid="about-update-badge"
              className="font-mono tabular-nums"
            >
              v{availableVersion}
            </Badge>
          ) : null
        }
      />

      {error ? (
        <div
          role="alert"
          data-testid="about-update-error"
          className="glass-mosaic-rose flex flex-col gap-2 px-4 py-3 text-xs text-destructive"
        >
          <div className="flex items-start gap-2">
            <AlertCircle size={14} className="mt-0.5 shrink-0" aria-hidden="true" />
            <span className="select-text">{formatCjkSpacing(formatUpdateError(t, error))}</span>
          </div>
          <div className="flex items-center justify-end gap-2">
            <a
              href={releasePageUrl}
              target="_blank"
              rel="noopener noreferrer"
              className="inline-flex items-center gap-1 text-[11px] font-medium underline underline-offset-2"
            >
              <span>{t('updateOpenReleasePage')}</span>
              <ExternalLink size={11} aria-hidden="true" />
            </a>
          </div>
        </div>
      ) : null}

      {!isDebugFlavor ? (
        <div className="flex min-h-[52px] flex-wrap items-center justify-between gap-3 px-4 py-2.5">
          <div className="min-w-0">
            <div className="text-xs font-medium text-foreground">{t('updateChannelLabel')}</div>
            <div className="mt-0.5 text-[11px] text-muted-foreground">
              {isPrFlavor
                ? prNumber !== null
                  ? formatCjkSpacing(t('updateChannelPrHint', { pr: prNumber }))
                  : t('updateChannelPrUnknownHint')
                : channel === 'beta'
                  ? t('updateChannelBetaHint')
                  : t('updateChannelStableHint')}
            </div>
          </div>
          {isPrFlavor ? (
            <Badge
              variant="glass"
              data-testid="about-update-channel-pr"
              className="font-mono tabular-nums"
            >
              {prNumber !== null ? `PR #${prNumber}` : t('updateChannelPr')}
            </Badge>
          ) : (
            <UpdateChannelToggle
              value={channel === 'beta' ? 'beta' : 'stable'}
              disabled={busy}
              onChange={(next) => {
                if (next !== channel) {
                  void updater.selectChannel(next);
                }
              }}
            />
          )}
        </div>
      ) : null}

      <div className="flex flex-col gap-3 px-4 py-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 flex-1 items-center gap-2 text-xs text-foreground">
            {!isDebugFlavor && (phase === 'checking' || isProgressPhase) ? (
              <ProgressRing size={14} className="shrink-0" />
            ) : !isDebugFlavor &&
              (phase === 'up_to_date' || phase === 'android_installer_started') ? (
              <CheckCircle2
                size={14}
                className="shrink-0 text-emerald-600 dark:text-emerald-400"
                aria-hidden="true"
              />
            ) : !isDebugFlavor && phase === 'android_permission_required' ? (
              <ShieldAlert
                size={14}
                className="shrink-0 text-amber-600 dark:text-amber-400"
                aria-hidden="true"
              />
            ) : null}
            <span data-testid="about-update-status" className="min-w-0 break-words tabular-nums">
              {statusLine}
            </span>
          </div>

          {!isDebugFlavor ? (
            <div className="flex shrink-0 items-center gap-2">
              {(phase === 'available' ||
                phase === 'android_permission_required' ||
                phase === 'android_installer_started' ||
                phase === 'error') &&
              result?.status === 'update_available' &&
              result.can_install_in_app ? (
                <Button
                  variant="cobalt"
                  size="sm"
                  data-testid="about-update-install-btn"
                  disabled={busy}
                  leadingIcon={<Download size={13} aria-hidden="true" />}
                  onClick={() => void updater.installUpdate()}
                >
                  {phase === 'android_permission_required'
                    ? t('updateContinueInstallAction')
                    : t('updateInstallAction')}
                </Button>
              ) : null}

              {phase === 'unsupported' || (phase === 'available' && !result?.can_install_in_app) ? (
                <a
                  href={releasePageUrl}
                  target="_blank"
                  rel="noopener noreferrer"
                  data-testid="about-update-release-link"
                  className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-glass-control px-3 text-xs font-medium text-foreground transition-colors hover:bg-glass-control-hover focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <span>{t('updateOpenReleasePage')}</span>
                  <ExternalLink size={12} aria-hidden="true" />
                </a>
              ) : null}

              {!isProgressPhase ? (
                <Button
                  variant="tonal"
                  size="sm"
                  data-testid="about-update-check-btn"
                  disabled={busy}
                  leadingIcon={<RefreshCw size={13} aria-hidden="true" />}
                  onClick={() => void updater.checkForUpdates({ silent: false })}
                >
                  {t('updateCheckAction')}
                </Button>
              ) : null}
            </div>
          ) : null}
        </div>

        {isProgressPhase ? (
          <div data-testid="about-update-progress" className="flex flex-col gap-1">
            <LinearProgress
              value={phase === 'downloading' ? percent : null}
              label={statusLine}
            />
          </div>
        ) : null}

        {phase === 'android_permission_required' ? (
          <p
            data-testid="about-update-android-permission-hint"
            className="m-0 rounded-xl bg-amber-500/10 px-3 py-2 text-[11px] leading-relaxed text-amber-800 dark:text-amber-300"
          >
            {formatCjkSpacing(t('updateAndroidPermissionHint'))}
          </p>
        ) : null}

        {result?.status === 'update_available' && result.notes ? (
          <GlassSection variant="inset" data-testid="about-update-notes">
            <pre className="m-0 max-h-40 overflow-y-auto px-3.5 py-2.5 font-sans text-[11.5px] leading-relaxed whitespace-pre-wrap text-muted-foreground select-text">
              {result.notes}
            </pre>
          </GlassSection>
        ) : null}
      </div>
    </GlassSection>
  );
}
