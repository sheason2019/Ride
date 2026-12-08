import { useCallback, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { DaemonEntry, HostFailure } from '@ride/sdk';
import { Button, Dialog, ProgressRing } from '@ride/ui';
import { DaemonConnectionsPanel } from '../components/DaemonConnectionsPanel';

export interface DaemonManagerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  currentRemoteUrl: string;
  daemons: DaemonEntry[];
  onSwitch: (url: string, secret?: string | null) => Promise<HostFailure | null>;
  onForget: (url: string) => Promise<void>;
  onOpenDaemonPage?: () => void;
}

export function DaemonManager({
  open,
  onOpenChange,
  currentRemoteUrl,
  daemons,
  onSwitch,
  onForget,
  onOpenDaemonPage,
}: DaemonManagerProps) {
  const { t } = useTranslation();
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState(false);
  const [submitSignal, setSubmitSignal] = useState(0);
  const [cancelAddSignal, setCancelAddSignal] = useState(0);

  const handleAddingChange = useCallback((nextAdding: boolean, nextBusy: boolean) => {
    setAdding(nextAdding);
    setBusy(nextBusy);
  }, []);

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      dismissible={!busy}
      title={t('connectDaemonTitle')}
      actions={
        !adding ? (
          <div className="flex w-full items-center justify-between gap-2">
            {onOpenDaemonPage ? (
              <Button
                variant="tonal"
                disabled={busy}
                onClick={() => {
                  onOpenChange(false);
                  onOpenDaemonPage();
                }}
              >
                {t('openDaemonPage')}
              </Button>
            ) : (
              <span />
            )}
            <Button variant="ghost" disabled={busy} onClick={() => onOpenChange(false)}>
              {t('cancel')}
            </Button>
          </div>
        ) : (
          <>
            <Button
              variant="ghost"
              disabled={busy}
              onClick={() => setCancelAddSignal((n) => n + 1)}
            >
              {t('back')}
            </Button>
            <Button
              variant="filled"
              disabled={busy}
              leadingIcon={busy ? <ProgressRing size={15} /> : undefined}
              onClick={() => setSubmitSignal((n) => n + 1)}
            >
              {t('connect')}
            </Button>
          </>
        )
      }
    >
      <DaemonConnectionsPanel
        currentRemoteUrl={currentRemoteUrl}
        daemons={daemons}
        onSwitch={onSwitch}
        onForget={onForget}
        onSwitched={() => onOpenChange(false)}
        resetTrigger={open}
        onAddingChange={handleAddingChange}
        submitSignal={submitSignal}
        cancelAddSignal={cancelAddSignal}
      />
    </Dialog>
  );
}
