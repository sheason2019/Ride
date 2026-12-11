import { Download, Layers, Package, Server } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, ProgressRing } from '@ride/ui';
import type { BundleCatalogEntry } from '@ride/sdk';
import { BundleDialogs } from '../components/BundleDialogs';
import { useBundleManager } from '../modules/settings/useBundleManager';
import type { HostBridge } from '../state/hostBridge';

export interface EmptyWorkspaceScreenProps {
  daemonLabel: string;
  bridge?: HostBridge;
  catalog?: BundleCatalogEntry[];
  aliases?: Record<string, string>;
  onRefreshBundles?: () => Promise<void>;
  onManageBundles: () => void;
  onOpenDaemonPage: () => void;
}

export function EmptyWorkspaceScreen({
  daemonLabel,
  bridge,
  catalog = [],
  aliases,
  onRefreshBundles,
  onManageBundles,
  onOpenDaemonPage,
}: EmptyWorkspaceScreenProps) {
  const { t } = useTranslation();
  const mgr = useBundleManager({
    bridge: bridge ?? ({
      prefsLoad: async () => ({
        theme: 'system',
        locale: 'system',
        daemons: [],
        current: '',
        token: '',
      }),
      prefsSave: async () => {},
      bootStart: async () => ({
        ready: false,
        url: '',
        bundle_sync: { phase: 'connecting' },
      }),
      daemonSwitch: async () => ({
        ready: false,
        url: '',
        bundle_sync: { phase: 'connecting' },
      }),
      daemonForget: async () => [],
      bundleInstallUrl: async (name) => ({ name, version: '0.0.0', enabled: false, pending: [] }),
      bundleInstallBytes: async () => ({ name: '', version: '0.0.0', enabled: false, pending: [] }),
      bundleSetEnabled: async (name, enabled) => ({ name, version: '0.0.0', enabled, pending: [] }),
      bundlesList: async () => [],
      syncBundles: async () => ({ phase: 'connecting' }),
      subscribeHostEvents: async () => {},
      pickBundleArchive: async () => null,
    }),
    uiModules: [],
    aliases,
    onRefreshBundles: onRefreshBundles ?? (async () => {}),
  });

  const installing = mgr.busyName === '__install__';
  const hasCatalog = catalog.length > 0 && Boolean(bridge);

  return (
    <div
      data-testid="empty-workspace-screen"
      className="flex min-h-0 flex-1 items-center justify-center overflow-x-clip overflow-y-auto p-4 sm:p-10"
      style={{
        paddingTop: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px) + 1rem)',
        paddingBottom: 'calc(var(--inset-bottom, 0px) + var(--keyboard-height, 0px) + 1rem)',
        paddingLeft: 'calc(var(--inset-left, 0px) + 1rem)',
        paddingRight: 'calc(var(--inset-right, 0px) + 1rem)',
      }}
    >
      <div className="glass-pane-card flex w-full max-w-[460px] min-w-0 flex-col items-center rounded-2xl px-5 py-7 text-center sm:px-7 sm:py-8">
        <div className="glass-pane-cobalt mb-4 flex size-12 items-center justify-center rounded-2xl text-primary">
          <Layers size={22} strokeWidth={1.75} />
        </div>
        <h1 className="m-0 text-lg font-semibold tracking-tight text-foreground">
          {t('emptyWorkspaceTitle')}
        </h1>
        <p className="mt-2 mb-0 text-sm leading-relaxed text-muted-foreground">
          {t('emptyWorkspaceDescription', { daemon: daemonLabel })}
        </p>

        {hasCatalog && (
          <div className="mt-5 flex w-full min-w-0 flex-col gap-2">
            {catalog.map((entry, idx) => (
              <div
                key={entry.id}
                className="glass-mosaic-cobalt flex min-w-0 flex-wrap items-center justify-between gap-3 rounded-xl px-4 py-3 text-left"
              >
                <div className="min-w-0 flex-1 basis-[140px]">
                  <div className="truncate text-sm font-medium text-foreground">{entry.title}</div>
                  {entry.description && (
                    <div className="mt-0.5 line-clamp-2 text-xs text-muted-foreground">
                      {entry.description}
                    </div>
                  )}
                </div>
                <Button
                  variant={idx === 0 ? 'cobalt' : 'outline'}
                  size="sm"
                  disabled={installing}
                  data-testid={`empty-workspace-install-${entry.id}`}
                  className="h-auto min-h-8 max-w-full shrink whitespace-normal rounded-xl px-3.5 py-1.5 text-center"
                  leadingIcon={
                    installing ? <ProgressRing size={14} /> : <Download size={14} />
                  }
                  onClick={() => void mgr.handleInstallSpec(entry.reference)}
                >
                  {t('emptyWorkspaceInstallCatalog', { title: entry.title })}
                </Button>
              </div>
            ))}
          </div>
        )}

        <div className="mt-6 flex w-full min-w-0 flex-wrap items-center justify-center gap-2.5">
          <Button
            variant={hasCatalog ? 'outline' : 'cobalt'}
            size="sm"
            data-testid="empty-workspace-bundles-btn"
            className="h-auto min-h-9 max-w-full shrink whitespace-normal rounded-xl px-4 py-1.5 text-center"
            leadingIcon={<Package size={15} />}
            onClick={onManageBundles}
          >
            {t('emptyWorkspaceManageBundles')}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            data-testid="empty-workspace-daemon-btn"
            className="h-auto min-h-9 max-w-full shrink whitespace-normal rounded-xl px-3.5 py-1.5 text-center text-muted-foreground hover:text-foreground"
            leadingIcon={<Server size={15} />}
            onClick={onOpenDaemonPage}
          >
            {t('emptyWorkspaceSwitchDaemon')}
          </Button>
        </div>
      </div>

      <BundleDialogs manager={mgr} />
    </div>
  );
}
