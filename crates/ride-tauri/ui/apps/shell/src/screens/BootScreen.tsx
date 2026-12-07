import { useState } from 'react';
import { Check, Copy, RefreshCw, Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { HostFailure } from '@ride/sdk';
import { Button, Card, ProgressRing } from '@ride/ui';

export interface BootScreenProps {
  error: HostFailure | null;
  daemonUrl: string;
  onRetry: () => void;
  onOpenDaemonManager: () => void;
}

export function formatFailureSummary(t: (k: string, o?: Record<string, unknown>) => string, failure: HostFailure): string {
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
      style={{
        flex: 1,
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <div
        style={{
          width: '100%',
          maxWidth: '560px',
          display: 'flex',
          flexDirection: 'column',
          alignItems: 'center',
          gap: '16px',
          textAlign: 'center',
        }}
      >
        {!error ? (
          <>
            <ProgressRing size={32} label={t('startingRide')} />
            <p
              style={{
                margin: 0,
                fontSize: 'var(--md-sys-typescale-title-medium-size)',
                color: 'var(--md-sys-color-on-surface)',
              }}
            >
              {t('startingRide')}
            </p>
          </>
        ) : (
          <Card variant="filled" style={{ width: '100%', textAlign: 'left', display: 'flex', flexDirection: 'column', gap: '12px' }}>
            <div
              style={{
                fontSize: 'var(--md-sys-typescale-title-large-size)',
                fontWeight: 500,
                color: 'var(--md-sys-color-error)',
              }}
            >
              {t('daemonStartFailed')}
            </div>
            <div style={{ color: 'var(--md-sys-color-on-surface-variant)' }}>
              {formatFailureSummary(t, error)}
            </div>
            <div
              style={{
                padding: '12px',
                borderRadius: 'var(--md-sys-shape-corner-small)',
                background: 'var(--md-sys-color-surface-container)',
                fontFamily: 'var(--md-ref-typeface-mono)',
                fontSize: 'var(--md-sys-typescale-body-small-size)',
                whiteSpace: 'pre-wrap',
                wordBreak: 'break-word',
              }}
            >
              {detailsText}
            </div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px', alignItems: 'center' }}>
              <Button variant="filled" leadingIcon={<RefreshCw size={16} />} onClick={onRetry}>
                {t('retry')}
              </Button>
              <Button variant="outlined" leadingIcon={<Server size={16} />} onClick={onOpenDaemonManager}>
                {t('connectToDaemon')}
              </Button>
              <Button
                variant="text"
                leadingIcon={copied ? <Check size={16} /> : <Copy size={16} />}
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
