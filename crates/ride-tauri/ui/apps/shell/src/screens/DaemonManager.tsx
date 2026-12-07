import { useEffect, useState } from 'react';
import { Globe, Laptop, Plus, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { DaemonEntry, HostFailure } from '@ride/sdk';
import { Button, Dialog, IconButton, List, ListItem, ProgressRing, TextField } from '@ride/ui';
import { formatFailureSummary } from './BootScreen';

export interface DaemonManagerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  currentRemoteUrl: string;
  daemons: DaemonEntry[];
  onSwitch: (url: string, secret?: string | null) => Promise<HostFailure | null>;
  onForget: (url: string) => Promise<void>;
}

export function DaemonManager({
  open,
  onOpenChange,
  currentRemoteUrl,
  daemons,
  onSwitch,
  onForget,
}: DaemonManagerProps) {
  const { t } = useTranslation();
  const [adding, setAdding] = useState(false);
  const [urlInput, setUrlInput] = useState(currentRemoteUrl);
  const [secretInput, setSecretInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [connectingUrl, setConnectingUrl] = useState<string | null>(null);
  const [failure, setFailure] = useState<HostFailure | null>(null);

  useEffect(() => {
    if (open) {
      setAdding(false);
      setUrlInput(currentRemoteUrl);
      setSecretInput('');
      setFailure(null);
      setConnectingUrl(null);
    }
  }, [open, currentRemoteUrl]);

  const handleSwitch = async (target: string) => {
    if (busy) return;
    setBusy(true);
    setConnectingUrl(target);
    setFailure(null);
    const err = await onSwitch(target, null);
    setBusy(false);
    setConnectingUrl(null);
    if (!err) {
      onOpenChange(false);
      return;
    }
    setFailure(err);
    setUrlInput(target);
    setSecretInput('');
    setAdding(true);
  };

  const handleConnect = async () => {
    if (busy) return;
    setBusy(true);
    setFailure(null);
    const err = await onSwitch(urlInput, secretInput);
    setBusy(false);
    if (!err) {
      onOpenChange(false);
      return;
    }
    setFailure(err);
  };

  return (
    <Dialog
      open={open}
      onOpenChange={onOpenChange}
      dismissible={!busy}
      title={t('connectDaemonTitle')}
      actions={
        !adding ? (
          <Button variant="text" disabled={busy} onClick={() => onOpenChange(false)}>
            {t('cancel')}
          </Button>
        ) : (
          <>
            <Button
              variant="text"
              disabled={busy}
              onClick={() => {
                setAdding(false);
                setFailure(null);
              }}
            >
              {t('back')}
            </Button>
            <Button
              variant="filled"
              disabled={busy}
              leadingIcon={busy ? <ProgressRing size={16} /> : undefined}
              onClick={handleConnect}
            >
              {t('connect')}
            </Button>
          </>
        )
      }
    >
      {!adding ? (
        <List>
          <ListItem
            leading={
              busy && connectingUrl === '' ? <ProgressRing size={18} /> : <Laptop size={18} />
            }
            title={t('daemonLocal')}
            supporting={t('daemonUrlLocalHint')}
            selected={currentRemoteUrl === ''}
            disabled={busy}
            onPress={() => handleSwitch('')}
          />
          {daemons.map((entry) => {
            const isCurrent = entry.url === currentRemoteUrl;
            return (
              <ListItem
                key={entry.url}
                leading={
                  busy && connectingUrl === entry.url ? (
                    <ProgressRing size={18} />
                  ) : (
                    <Globe size={18} />
                  )
                }
                title={entry.url}
                supporting={entry.token ? t('daemonTokenSaved') : undefined}
                selected={isCurrent}
                disabled={busy}
                onPress={() => handleSwitch(entry.url)}
                trailing={
                  !isCurrent ? (
                    <IconButton
                      label={t('delete')}
                      disabled={busy}
                      onClick={() => void onForget(entry.url)}
                    >
                      <Trash2 size={16} />
                    </IconButton>
                  ) : undefined
                }
              />
            );
          })}
          <ListItem
            leading={<Plus size={18} />}
            title={t('daemonNewConnection')}
            disabled={busy}
            onPress={() => {
              setAdding(true);
              setFailure(null);
            }}
          />
        </List>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: '14px' }}>
          <TextField
            label="URL"
            placeholder="https://ride.example.com"
            supportingText={t('daemonUrlLocalHint')}
            value={urlInput}
            disabled={busy}
            onChange={(e) => setUrlInput(e.target.value)}
          />
          <TextField
            label={t('daemonSecretHint')}
            type="password"
            value={secretInput}
            disabled={busy}
            onChange={(e) => setSecretInput(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') void handleConnect();
            }}
          />
          {failure && (
            <div
              role="alert"
              style={{
                color: 'var(--md-sys-color-error)',
                fontSize: 'var(--md-sys-typescale-body-medium-size)',
              }}
            >
              {formatFailureSummary(t, failure)}
            </div>
          )}
        </div>
      )}
    </Dialog>
  );
}
