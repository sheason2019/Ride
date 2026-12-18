import { useCallback, useEffect, useState } from 'react';
import { Monitor, RefreshCw } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, IconButton, ProgressRing, SafeArea } from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import type { MachineEntry } from '../shared/types';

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

  useEffect(() => {
    sdk.layout?.topBar?.setTopBar({
      title: t('toolMachinesList'),
    });
  }, [sdk, t]);

  useEffect(() => () => sdk.layout?.topBar?.setTopBar(null), [sdk]);

  return (
    <SafeArea
      bottomInset="keyboard"
      minimum={{ top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }}
      className="flex h-full min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
    >
      <div
        data-testid="machines-screen"
        className="min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 pt-4 pb-8 sm:pt-6"
      >
        <div className="mx-auto flex w-full max-w-[760px] flex-col gap-4">
          <div className="glass-pane-mosaic overflow-hidden rounded-2xl">
            <section
              data-testid="workspace-machines-pane"
              className="glass-mosaic-card flex flex-col gap-3 px-5 py-4"
            >
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-2">
                  <Monitor size={17} className="text-primary" />
                  <h2 className="m-0 text-sm font-semibold text-foreground">
                    {t('toolMachinesList')}
                  </h2>
                </div>
                <IconButton
                  variant="ghost"
                  size="xs"
                  label={t('bundlesRefresh')}
                  data-testid="refresh-machines-btn"
                  onClick={() => void loadMachines()}
                >
                  <RefreshCw size={15} />
                </IconButton>
              </div>

              {loading && <ProgressRing size={20} />}
              {error && <div className="text-sm text-destructive">{error}</div>}
              {!loading && !error && machines.length === 0 && (
                <div className="text-sm text-muted-foreground">{t('daemonLocal')}</div>
              )}
              {machines.length > 0 && (
                <div className="flex flex-col divide-y divide-glass-lead-line-subtle">
                  {machines.map((m) => (
                    <div
                      key={m.id}
                      data-testid={`machine-item-${m.id}`}
                      className="flex items-center justify-between px-3.5 py-2.5"
                    >
                      <div>
                        <div className="text-sm font-medium text-foreground">
                          {m.name || m.host || m.id}
                        </div>
                        <div className="text-xs text-muted-foreground">
                          {[m.host, m.os, m.arch].filter(Boolean).join(' · ') || m.id}
                        </div>
                      </div>
                      <Badge variant={m.online ? 'success' : 'secondary'}>
                        {m.status || (m.online ? 'online' : 'offline')}
                      </Badge>
                    </div>
                  ))}
                </div>
              )}
            </section>
          </div>
        </div>
      </div>
    </SafeArea>
  );
}
