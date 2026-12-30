import { useEffect, useState } from 'react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import { Button, Dialog, ProgressRing, TextField, useImeComposition } from '@ride/ui';
import type { HostFailure } from '../state/hostTypes';
import { useBackHandler } from '../state/backStack';
import { formatFailureSummary } from '../state/hostFailure';

export function CentralConnectDialog({
  open,
  initialUrl,
  initialFailure,
  onOpenChange,
  onConnect,
}: {
  open: boolean;
  initialUrl: string;
  initialFailure: HostFailure | null;
  onOpenChange: (open: boolean) => void;
  onConnect: (url: string, secret: string) => Promise<HostFailure | null>;
}) {
  const { t } = useTranslation();
  const secretIme = useImeComposition();
  const [urlInput, setUrlInput] = useState(initialUrl);
  const [secretInput, setSecretInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<HostFailure | null>(initialFailure);
  const [shakeTick, setShakeTick] = useState(0);

  useEffect(() => {
    if (open) {
      setUrlInput(initialUrl);
      setSecretInput('');
      setFailure(initialFailure);
      setShakeTick(initialFailure ? 1 : 0);
    }
  }, [open, initialUrl, initialFailure]);

  const handleSubmit = async () => {
    if (busy) return;
    setBusy(true);
    setFailure(null);
    const err = await onConnect(urlInput, secretInput);
    setBusy(false);
    if (!err) {
      onOpenChange(false);
      return;
    }
    setFailure(err);
    setShakeTick((n) => n + 1);
  };

  useBackHandler(
    () => {
      if (!busy) {
        onOpenChange(false);
      }
      return true;
    },
    open,
  );

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      title={t('connectCentralTitle')}
      description={t('centralUrlLocalHint')}
      actions={
        <>
          <Button variant="tonal" disabled={busy} onClick={() => onOpenChange(false)}>
            {t('cancel')}
          </Button>
          <Button
            variant="default"
            size="default"
            disabled={busy}
            data-testid="central-dialog-connect-btn"
            leadingIcon={busy ? <ProgressRing size={14} /> : undefined}
            onClick={() => void handleSubmit()}
          >
            {t('connect')}
          </Button>
        </>
      }
    >
      <m.div
        key={shakeTick}
        initial={false}
        animate={shakeTick > 0 ? { x: [0, -5, 5, -3, 3, 0] } : undefined}
        transition={{ duration: 0.26 }}
        className="flex flex-col gap-3"
      >
        <TextField
          label="URL"
          placeholder="https://ride.example.com"
          value={urlInput}
          disabled={busy}
          errorText={failure ? formatFailureSummary(t, failure) : undefined}
          onChange={(e) => setUrlInput(e.target.value)}
        />
        <TextField
          label={t('centralSecretHint')}
          type="password"
          value={secretInput}
          disabled={busy}
          onChange={(e) => setSecretInput(e.target.value)}
          {...secretIme.compositionProps}
          onKeyDown={(e) => {
            if (secretIme.isComposingKeyDown(e)) return;
            if (e.key === 'Enter') void handleSubmit();
          }}
        />
      </m.div>
    </Dialog>
  );
}
