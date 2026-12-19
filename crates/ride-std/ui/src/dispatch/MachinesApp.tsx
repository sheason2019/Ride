import { useCallback, useEffect, useState } from 'react';
import { AlertCircle, RefreshCw } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, IconButton, ProgressRing, SafeArea, cn } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';
import type { MachineEntry } from '../shared/types';

function parseMachineDisplay(m: MachineEntry): {
  key: string;
  testId: string;
  title: string;
  subtitle: string;
  online: boolean;
} {
  const raw = (m.machine ?? '').trim();
  const colonIdx = raw.indexOf(':');
  const uid = colonIdx >= 0 ? raw.slice(0, colonIdx) : raw;
  const cwd = colonIdx >= 0 ? raw.slice(colonIdx + 1) : '';
  const key = raw || m.id || uid || 'unknown';
  const testId = uid || m.id || key;
  const title = m.name || cwd || uid || m.host || m.id || key;
  const subtitle = [uid, m.host, m.os, m.arch].filter(Boolean).join(' · ') || key;
  const online = m.online ?? true;
  return { key, testId, title, subtitle, online };
}

export function MachinesApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t } = useTranslation();

  const [machines, setMachines] = useState<MachineEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadMachines = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const reply = await sdk.ext.http<{ machines?: MachineEntry[] }>({
        target: 'self',
        method: 'GET',
        path: '/machines',
      });
      if (reply.status >= 200 && reply.status < 300) {
        const list = Array.isArray(reply.body?.machines) ? reply.body.machines : [];
        setMachines(list);
      } else {
        setMachines([]);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoading(false);
    }
  }, [sdk]);

  useEffect(() => {
    void loadMachines();
  }, [loadMachines]);

  return (
    <SafeArea
      bottomInset="keyboard"
      minimum={{ top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }}
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
    >
      <L2TopBar
        onBack={() => void sdk.navigation.goBack()}
        backLabel={t('back')}
        title={t('machines')}
      />
      <div
        data-testid="machines-screen"
        className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-5 pt-4 pb-16 sm:px-8 sm:pt-6"
      >
        <div className="mx-auto flex w-full max-w-[680px] flex-col gap-4">
          <div className="glass-pane-mosaic overflow-hidden rounded-2xl">
            <section
              data-testid="workspace-machines-pane"
              className="glass-mosaic-card min-w-0 divide-y divide-glass-lead-line-subtle"
            >
              <div className="flex min-w-0 items-center justify-between gap-2 px-4 py-3">
                <div className="flex min-w-0 items-baseline gap-2">
                  <h2 className="m-0 text-sm font-medium text-foreground">{t('machines')}</h2>
                  <span className="font-mono text-xs text-muted-foreground tabular-nums">
                    {machines.length}
                  </span>
                </div>
                <IconButton
                  variant="tonal"
                  size="sm"
                  label={t('bundlesRefresh')}
                  data-testid="refresh-machines-btn"
                  disabled={loading}
                  onClick={() => void loadMachines()}
                >
                  {loading ? <ProgressRing size={14} /> : <RefreshCw size={14} />}
                </IconButton>
              </div>

              {error && (
                <div
                  role="alert"
                  className="glass-mosaic-rose flex items-start gap-2.5 px-4 py-3 text-[13px] text-foreground select-text"
                >
                  <AlertCircle
                    size={15}
                    className="mt-0.5 shrink-0 text-rose-600 dark:text-rose-400"
                  />
                  <div className="min-w-0 flex-1 leading-relaxed">{error}</div>
                </div>
              )}

              {!loading && !error && machines.length === 0 && (
                <div className="px-6 py-8 text-center text-[13px] text-muted-foreground">
                  {t('machinesEmpty')}
                </div>
              )}

              {machines.map((m) => {
                const info = parseMachineDisplay(m);
                return (
                  <div
                    key={info.key}
                    data-testid={`machine-item-${info.testId}`}
                    title={m.machine ?? info.title}
                    className="ride-pressable-row flex min-h-[52px] items-center justify-between gap-3 px-4 py-2.5"
                  >
                    <div className="flex min-w-0 items-center gap-2.5">
                      <span
                        aria-hidden="true"
                        className={cn(
                          'size-1.5 shrink-0 rounded-full',
                          info.online ? 'bg-emerald-500' : 'bg-slate-400 dark:bg-slate-500',
                        )}
                      />
                      <div className="min-w-0">
                        <div
                          className={cn(
                            'truncate text-[14px] font-medium text-foreground',
                            !m.name && Boolean(m.machine) && 'font-mono text-[13px]',
                          )}
                        >
                          {info.title}
                        </div>
                        <div className="mt-0.5 truncate font-mono text-[11.5px] text-muted-foreground tabular-nums">
                          {info.subtitle}
                        </div>
                      </div>
                    </div>
                    <Badge variant={info.online ? 'success' : 'secondary'} className="shrink-0">
                      {m.status || (info.online ? t('machineOnline') : t('machineOffline'))}
                    </Badge>
                  </div>
                );
              })}
            </section>
          </div>
        </div>
      </div>
    </SafeArea>
  );
}
