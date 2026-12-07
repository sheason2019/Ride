import { Package, RefreshCw, Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { BundleSyncState } from '@ride/sdk';
import { Badge, Button, Card, LinearProgress } from '@ride/ui';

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
      className="flex flex-1 items-center justify-center p-6"
    >
      <Card
        variant="glass"
        className="flex w-full max-w-lg flex-col gap-4 rounded-[24px] p-6"
      >
        <div className="flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="flex size-9 items-center justify-center rounded-xl bg-primary/12 text-primary">
              <Package className="size-4.5" />
            </div>
            <h2 className="m-0 text-base font-semibold text-foreground">{t('bundleSyncTitle')}</h2>
          </div>
          {progress !== null && !errorMessage && (
            <Badge variant="glass" className="tabular-nums">
              {progress}%
            </Badge>
          )}
        </div>

        <p className="m-0 text-sm text-muted-foreground">{statusLabel}</p>

        {!errorMessage && <LinearProgress value={progress} label={statusLabel} />}

        {errorMessage && (
          <>
            <div
              role="alert"
              className="rounded-xl border border-destructive/30 bg-destructive/10 p-3 text-sm text-destructive"
            >
              {errorMessage}
            </div>
            <p className="m-0 text-xs text-muted-foreground">{t('bundleSyncReinstallHint')}</p>
            <div className="flex flex-wrap items-center gap-2 pt-1">
              <Button variant="filled" leadingIcon={<RefreshCw size={15} />} onClick={onRetrySync}>
                {t('retry')}
              </Button>
              <Button variant="tonal" leadingIcon={<Package size={15} />} onClick={onOpenBootstrap}>
                {t('bundlesInstall')}
              </Button>
              <Button
                variant="glass"
                leadingIcon={<Server size={15} />}
                onClick={onOpenDaemonManager}
              >
                {t('connectToDaemon')}
              </Button>
            </div>
          </>
        )}
      </Card>
    </div>
  );
}
