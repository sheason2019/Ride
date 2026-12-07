import { Package, RefreshCw, Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { BundleSyncState } from '@ride/sdk';
import { Button, Card, LinearProgress } from '@ride/ui';

export interface BundleSyncScreenProps {
  state: BundleSyncState;
  onRetrySync: () => void;
  onOpenDaemonManager: () => void;
  onOpenBootstrap: () => void;
}

export function BundleSyncScreen({
  state,
  onRetrySync,
  onOpenDaemonManager,
  onOpenBootstrap,
}: BundleSyncScreenProps) {
  const { t } = useTranslation();

  let statusLabel = t('bundleSyncConnecting');
  let progress: number | null = null;
  let errorMessage: string | null = null;

  switch (state.phase) {
    case 'connecting':
      statusLabel = t('bundleSyncConnecting');
      break;
    case 'fetching_manifest':
      statusLabel = t('bundleSyncFetchingManifest');
      break;
    case 'downloading': {
      statusLabel = t('bundleSyncDownloading', {
        current: state.current,
        completed: state.completed,
        total: state.total,
      });
      if (state.bytes_total > 0) {
        progress = Math.round((state.bytes_done / state.bytes_total) * 100);
      } else if (state.total > 0) {
        progress = Math.round((state.completed / state.total) * 100);
      }
      break;
    }
    case 'mounting':
      statusLabel = t('bundleSyncMounting', {
        current: state.current,
        completed: state.completed,
        total: state.total,
      });
      if (state.total > 0) {
        progress = Math.round((state.completed / state.total) * 100);
      }
      break;
    case 'error':
      statusLabel = t('bundleSyncFailed');
      errorMessage = state.message;
      progress = 0;
      break;
    case 'ready':
      progress = 100;
      break;
  }

  return (
    <div
      data-testid="bundle-sync-screen"
      style={{
        flex: 1,
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
      }}
    >
      <Card
        variant="filled"
        style={{
          width: '100%',
          maxWidth: '560px',
          display: 'flex',
          flexDirection: 'column',
          gap: '16px',
          padding: '24px',
        }}
      >
        <div
          style={{
            fontSize: 'var(--md-sys-typescale-title-large-size)',
            fontWeight: 500,
          }}
        >
          {t('bundleSyncTitle')}
        </div>

        <div style={{ color: 'var(--md-sys-color-on-surface-variant)' }}>{statusLabel}</div>

        {!errorMessage && <LinearProgress value={progress} label={statusLabel} />}

        {errorMessage && (
          <>
            <div
              role="alert"
              style={{
                padding: '12px',
                borderRadius: 'var(--md-sys-shape-corner-small)',
                background: 'var(--md-sys-color-error-container)',
                color: 'var(--md-sys-color-on-error-container)',
              }}
            >
              {errorMessage}
            </div>
            <div style={{ color: 'var(--md-sys-color-on-surface-variant)' }}>
              {t('bundleSyncReinstallHint')}
            </div>
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: '8px' }}>
              <Button variant="filled" leadingIcon={<RefreshCw size={16} />} onClick={onRetrySync}>
                {t('retry')}
              </Button>
              <Button variant="tonal" leadingIcon={<Package size={16} />} onClick={onOpenBootstrap}>
                {t('bundlesInstall')}
              </Button>
              <Button variant="outlined" leadingIcon={<Server size={16} />} onClick={onOpenDaemonManager}>
                {t('connectToDaemon')}
              </Button>
            </div>
          </>
        )}
      </Card>
    </div>
  );
}
