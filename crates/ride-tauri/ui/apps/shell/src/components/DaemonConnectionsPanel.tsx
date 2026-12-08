import { useEffect, useState } from 'react';
import { Globe, Laptop, Plus, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { DaemonEntry, HostFailure } from '@ride/sdk';
import { Button, IconButton, List, ListItem, ProgressRing, TextField } from '@ride/ui';
import { formatFailureSummary } from '../state/hostFailure';

export interface DaemonConnectionsPanelProps {
  currentRemoteUrl: string;
  daemons: DaemonEntry[];
  onSwitch: (url: string, secret?: string | null) => Promise<HostFailure | null>;
  onForget: (url: string) => Promise<void>;
  onSwitched?: () => void;
  resetTrigger?: number | boolean;
  onAddingChange?: (adding: boolean, busy: boolean) => void;
  submitSignal?: number;
  cancelAddSignal?: number;
}

export function DaemonConnectionsPanel({
  currentRemoteUrl,
  daemons,
  onSwitch,
  onForget,
  onSwitched,
  resetTrigger,
  onAddingChange,
  submitSignal,
  cancelAddSignal,
}: DaemonConnectionsPanelProps) {
  const { t } = useTranslation();
  const [adding, setAdding] = useState(false);
  const [urlInput, setUrlInput] = useState(currentRemoteUrl);
  const [secretInput, setSecretInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [connectingUrl, setConnectingUrl] = useState<string | null>(null);
  const [failure, setFailure] = useState<HostFailure | null>(null);

  useEffect(() => {
    setAdding(false);
    setUrlInput(currentRemoteUrl);
    setSecretInput('');
    setFailure(null);
    setConnectingUrl(null);
  }, [resetTrigger, currentRemoteUrl]);

  useEffect(() => {
    onAddingChange?.(adding, busy);
  }, [adding, busy, onAddingChange]);

  const handleSwitch = async (target: string) => {
    if (busy) return;
    setBusy(true);
    setConnectingUrl(target);
    setFailure(null);
    const err = await onSwitch(target, null);
    setBusy(false);
    setConnectingUrl(null);
    if (!err) {
      onSwitched?.();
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
      setAdding(false);
      onSwitched?.();
      return;
    }
    setFailure(err);
  };

  useEffect(() => {
    if (submitSignal && adding) {
      void handleConnect();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [submitSignal]);

  useEffect(() => {
    if (cancelAddSignal) {
      setAdding(false);
      setFailure(null);
    }
  }, [cancelAddSignal]);

  if (!adding) {
    return (
      <List>
        <ListItem
          leading={
            busy && connectingUrl === '' ? <ProgressRing size={18} /> : <Laptop size={18} />
          }
          title={t('daemonLocal')}
          supporting={t('daemonUrlLocalHint')}
          selected={currentRemoteUrl === ''}
          disabled={busy}
          onPress={() => void handleSwitch('')}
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
              onPress={() => void handleSwitch(entry.url)}
              trailing={
                !isCurrent ? (
                  <IconButton
                    label={t('delete')}
                    disabled={busy}
                    onClick={() => void onForget(entry.url)}
                  >
                    <Trash2 size={15} />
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
    );
  }

  return (
    <div className="flex flex-col gap-3.5">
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
          className="rounded-xl border border-destructive/30 bg-destructive/10 p-3 text-sm text-destructive"
        >
          {formatFailureSummary(t, failure)}
        </div>
      )}
      {submitSignal === undefined && (
        <div className="flex items-center justify-end gap-2">
          <Button
            variant="ghost"
            size="sm"
            disabled={busy}
            onClick={() => {
              setAdding(false);
              setFailure(null);
            }}
          >
            {t('cancel')}
          </Button>
          <Button
            variant="filled"
            size="sm"
            disabled={busy}
            leadingIcon={busy ? <ProgressRing size={15} /> : undefined}
            onClick={() => void handleConnect()}
          >
            {t('connect')}
          </Button>
        </div>
      )}
    </div>
  );
}
