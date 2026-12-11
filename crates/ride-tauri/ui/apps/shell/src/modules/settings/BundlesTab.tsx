import { ArrowUpCircle, Package, RefreshCw, RotateCcw, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, Button, Card, IconButton } from '@ride/ui';
import type { BundleView, SyncedUiModule } from '@ride/sdk';
import { BundleDialogs } from '../../components/BundleDialogs';
import {
  BundleExpandedDetails,
  BundleInstallBar,
  getBundleStatus,
} from '../../components/BundleManagement';
import type { HostBridge } from '../../state/hostBridge';
import { useBundleManager } from './useBundleManager';

export interface BundlesTabProps {
  bridge: HostBridge;
  bundles: BundleView[];
  bundleAliases?: Record<string, string>;
  uiModules: SyncedUiModule[];
  onRefreshBundles: () => Promise<void>;
}

export function BundlesTab({
  bridge,
  bundles,
  bundleAliases,
  uiModules,
  onRefreshBundles,
}: BundlesTabProps) {
  const { t } = useTranslation();
  const mgr = useBundleManager({
    bridge,
    uiModules,
    aliases: bundleAliases,
    onRefreshBundles,
  });

  // A bundle waiting on approval is the one thing this tab exists to act
  // on, so it sorts ahead of everything already running — stable within
  // each group, so the order below approval is the daemon's own.
  const rank = (b: BundleView) => (!b.enabled && b.pending.length > 0 ? 0 : 1);
  const orderedBundles = [...bundles].sort((a, b) => rank(a) - rank(b));

  return (
    <div data-testid="settings-bundles-tab" className="flex min-w-0 flex-col gap-4">
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <div className="text-sm font-semibold text-foreground">{t('bundlesTitle')}</div>
          <div className="text-xs text-muted-foreground">{t('bundlesDescription')}</div>
        </div>
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          {mgr.daemonVersion && (
            <span className="font-mono text-xs text-muted-foreground tabular-nums">
              {t('daemonVersionLabel', { version: mgr.daemonVersion })}
            </span>
          )}
          <IconButton
            label={t('bundlesRefresh')}
            onClick={() => void onRefreshBundles()}
            className="size-8 rounded-lg"
          >
            <RefreshCw size={15} />
          </IconButton>
        </div>
      </div>

      <BundleInstallBar manager={mgr} />

      {bundles.length === 0 ? (
        <Card variant="vellum" className="text-sm text-muted-foreground">
          {t('bundlesEmpty')}
        </Card>
      ) : (
        orderedBundles.map((bundle) => {
          const uiModSet = mgr.uiModuleNamesByBundle.get(bundle.name) ?? new Set<string>();
          const headlessModules = bundle.modules.filter((m) => !uiModSet.has(m));
          const isBusy = mgr.busyName === bundle.name;
          const status = getBundleStatus(t, bundle);
          return (
            <Card
              key={bundle.name}
              variant="vellum"
              data-testid={`bundle-card-${bundle.name}`}
              className="flex flex-col gap-2.5 p-5"
            >
              <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
                <div className="flex min-w-0 flex-wrap items-center gap-2">
                  <Package size={17} className="shrink-0 text-primary" />
                  <span className="min-w-0 break-all text-sm font-semibold text-foreground">{bundle.name}</span>
                  <Badge variant="glass" className="rounded-md tabular-nums">
                    {bundle.version}
                  </Badge>
                  <Badge variant={status.badgeVariant} className="rounded-md">
                    {status.label}
                  </Badge>
                </div>

                <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                  {bundle.pending.length > 0 && (
                    <Button
                      variant="filled"
                      size="xs"
                      onClick={() => mgr.setApprovalBundle(bundle)}
                    >
                      {t('bundleApprove')}
                    </Button>
                  )}
                  <Button
                    variant="tonal"
                    size="xs"
                    disabled={isBusy}
                    onClick={() => void mgr.handleToggle(bundle)}
                  >
                    {bundle.enabled ? t('bundleDisable') : t('bundleApproveAndEnable')}
                  </Button>
                  <IconButton
                    label={t('bundleUpgrade')}
                    disabled={isBusy}
                    onClick={() => void mgr.handleUpgrade(bundle)}
                    className="size-8 rounded-lg"
                  >
                    <ArrowUpCircle size={15} />
                  </IconButton>
                  {Boolean(
                    bundle.source &&
                    typeof bundle.source === 'object' &&
                    'last_good_digest' in bundle.source &&
                    (bundle.source as { last_good_digest?: string | null }).last_good_digest,
                  ) && (
                    <IconButton
                      label={t('bundleRollback')}
                      disabled={isBusy}
                      onClick={() => void mgr.handleRollback(bundle)}
                      className="size-8 rounded-lg"
                    >
                      <RotateCcw size={15} />
                    </IconButton>
                  )}
                  <IconButton
                    label={t('bundleRemove')}
                    disabled={isBusy}
                    onClick={() => mgr.setRemoveTarget(bundle)}
                    className="size-8 rounded-lg hover:bg-destructive/12 hover:text-destructive"
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
              </div>

              {bundle.last_error && (
                <div className="text-xs text-destructive select-text">{bundle.last_error}</div>
              )}

              <BundleExpandedDetails
                permissions={bundle.approved}
                modules={headlessModules}
                modulesLabel={`${t('bundleModules')} (headless)`}
                modulesTestId={`headless-modules-${bundle.name}`}
                showEmptyPermissions={false}
                className={headlessModules.length > 0 ? 'pt-0.5' : undefined}
              />
            </Card>
          );
        })
      )}

      <BundleDialogs manager={mgr} />
    </div>
  );
}
