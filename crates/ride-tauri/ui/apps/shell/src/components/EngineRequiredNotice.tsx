import { Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { BundleSyncState } from '@ride/sdk';
import { Button, Card } from '@ride/ui';

export interface EngineRequiredNoticeProps {
  ready: boolean;
  bundleSync: BundleSyncState;
  description: string;
  onOpenDaemonPage: () => void;
  testId?: string;
}

export function EngineRequiredNotice({
  ready,
  bundleSync,
  description,
  onOpenDaemonPage,
  testId,
}: EngineRequiredNoticeProps) {
  const { t } = useTranslation();

  const detail = !ready
    ? t('daemonDisconnectedDescription')
    : bundleSync.phase === 'error'
      ? t('daemonIncompatibleEngineDescription')
      : description;

  return (
    <div
      data-testid={testId}
      className="flex min-h-0 flex-1 items-center justify-center p-6"
    >
      <Card
        variant="glass"
        className="flex w-full max-w-md flex-col items-center gap-4 rounded-[24px] p-7 text-center"
      >
        <div className="flex size-12 items-center justify-center rounded-2xl bg-primary/12 text-primary">
          <Server size={22} />
        </div>
        <div className="flex flex-col gap-1.5">
          <h2 className="m-0 text-base font-semibold text-foreground">
            {t('featureUnavailableTitle')}
          </h2>
          <p className="m-0 text-sm leading-relaxed text-muted-foreground">{detail}</p>
        </div>
        <Button
          variant="filled"
          leadingIcon={<Server size={15} />}
          onClick={onOpenDaemonPage}
        >
          {t('goToDaemonManager')}
        </Button>
      </Card>
    </div>
  );
}
