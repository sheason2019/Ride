import { useState } from 'react';
import { AlertTriangle, Check, Copy, RefreshCw, Server, Sparkles } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { HostFailure } from '@ride/sdk';
import { Button, Card, ProgressRing } from '@ride/ui';

export interface BootScreenProps {
  error: HostFailure | null;
  daemonUrl: string;
  onRetry: () => void;
  onOpenDaemonManager: () => void;
}

export function formatFailureSummary(
  t: (k: string, o?: Record<string, unknown>) => string,
  failure: HostFailure,
): string {
  switch (failure.code) {
    case 'daemon_running':
      return t('failureDaemonRunning');
    case 'config_parse':
      return t('failureConfigParse');
    case 'daemon_io':
    case 'pref_io':
      return t('failureConfigIo');
    case 'daemon_bind':
      return t('failureBind');
    case 'transport':
      return t('failureTransport');
    case 'api':
      return t('failureApi', { status: failure.status ?? 0 });
    case 'stream':
      return t('failureStream');
    case 'unauthorized':
    case 'credential':
      return t('failureCredential');
    case 'invalid_request':
    case 'url':
      return failure.message || t('failureInvalid');
    default:
      return failure.message || t('failureOther');
  }
}

export function BootScreen({ error, daemonUrl, onRetry, onOpenDaemonManager }: BootScreenProps) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);

  const detailsText = error
    ? [
        `code: ${error.code}`,
        error.status != null ? `status: ${error.status}` : null,
        daemonUrl ? `daemon: ${daemonUrl}` : null,
        error.detail ? `detail: ${error.detail}` : null,
        `message: ${error.message}`,
      ]
        .filter(Boolean)
        .join('\n')
    : '';

  const copyDetails = async () => {
    if (typeof navigator !== 'undefined' && navigator.clipboard) {
      await navigator.clipboard.writeText(detailsText);
    }
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };

  return (
    <div
      data-testid="boot-screen"
      className="flex flex-1 items-center justify-center p-6"
    >
      <div className="w-full max-w-md">
        {!error ? (
          <Card
            variant="glass"
            className="flex flex-col items-center gap-4 rounded-[24px] p-8 text-center"
          >
            <div className="flex size-12 items-center justify-center rounded-2xl bg-primary/12 text-primary">
              <Sparkles className="size-6" />
            </div>
            <ProgressRing size={28} label={t('startingRide')} />
            <p className="m-0 text-sm font-medium text-foreground/90">{t('startingRide')}</p>
          </Card>
        ) : (
          <Card
            variant="glass"
            className="flex w-full flex-col gap-4 rounded-[24px] p-6 text-left"
          >
            <div className="flex items-start gap-3">
              <div className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-destructive/12 text-destructive">
                <AlertTriangle className="size-5" />
              </div>
              <div className="min-w-0 flex-1">
                <h2 className="m-0 text-base font-semibold text-foreground">
                  {t('daemonStartFailed')}
                </h2>
                <p className="mt-1 mb-0 text-sm text-muted-foreground">
                  {formatFailureSummary(t, error)}
                </p>
              </div>
            </div>

            <pre className="m-0 max-h-44 overflow-auto rounded-xl border border-border/70 bg-background/50 p-3 font-mono text-xs leading-relaxed whitespace-pre-wrap break-words text-foreground/85">
              {detailsText}
            </pre>

            <div className="flex flex-wrap items-center gap-2 pt-1">
              <Button variant="filled" leadingIcon={<RefreshCw size={15} />} onClick={onRetry}>
                {t('retry')}
              </Button>
              <Button
                variant="glass"
                leadingIcon={<Server size={15} />}
                onClick={onOpenDaemonManager}
              >
                {t('connectToDaemon')}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                leadingIcon={copied ? <Check size={15} /> : <Copy size={15} />}
                onClick={copyDetails}
              >
                {copied ? t('errorDetailsCopied') : t('copyErrorDetails')}
              </Button>
            </div>
          </Card>
        )}
      </div>
    </div>
  );
}
