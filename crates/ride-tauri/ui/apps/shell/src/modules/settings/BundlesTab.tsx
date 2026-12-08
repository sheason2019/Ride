import { ArrowUpCircle, Package, Plus, RefreshCw, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, Button, Card, IconButton, TextField } from '@ride/ui';
import type { BundleView, SyncedUiModule } from '@ride/sdk';
import { BundleDialogs } from '../../components/BundleDialogs';
import type { HostBridge } from '../../state/hostBridge';
import { useBundleManager } from './useBundleManager';

export interface BundlesTabProps {
  bridge: HostBridge;
  bundles: BundleView[];
  uiModules: SyncedUiModule[];
  onRefreshBundles: () => Promise<void>;
}

export function BundlesTab({
  bridge,
  bundles,
  uiModules,
  onRefreshBundles,
}: BundlesTabProps) {
  const { t } = useTranslation();
  const mgr = useBundleManager({ bridge, uiModules, onRefreshBundles });

  return (
    <div data-testid="settings-bundles-tab" className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <div className="text-sm font-semibold text-foreground">{t('bundlesTitle')}</div>
          <div className="text-xs text-muted-foreground">{t('bundlesDescription')}</div>
        </div>
        <div className="flex items-center gap-2">
          {mgr.versionInfo && (
            <span className="font-mono text-xs text-muted-foreground tabular-nums">
              {mgr.versionInfo}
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

      {/* Install row */}
      <Card variant="cobalt" className="flex flex-wrap items-center gap-2 p-4">
        <TextField
          placeholder={t('bundleInstallSpecHint')}
          aria-label={t('bundleInstallSpecLabel')}
          value={mgr.specInput}
          onChange={(e) => mgr.setSpecInput(e.target.value)}
          containerClassName="min-w-[220px] flex-1"
        />
        <Button
          variant="filled"
          disabled={!mgr.specInput.trim() || mgr.busyName === '__install__'}
          data-testid="bundle-install-url-btn"
          onClick={() => void mgr.handleInstallUrl()}
        >
          <Plus size={15} />
          <span>{t('bundleInstallAction')}</span>
        </Button>
        <Button
          variant="tonal"
          disabled={mgr.busyName === '__install__'}
          onClick={() => void mgr.handlePickZip()}
        >
          {t('bundleChooseLocalZip')}
        </Button>
      </Card>

      {bundles.length === 0 ? (
        <Card variant="vellum" className="text-sm text-muted-foreground">
          {t('bundlesEmpty')}
        </Card>
      ) : (
        bundles.map((bundle) => {
          const uiModSet = mgr.uiModuleNamesByBundle.get(bundle.name) ?? new Set<string>();
          const headlessModules = bundle.modules.filter((m) => !uiModSet.has(m));
          const isBusy = mgr.busyName === bundle.name;
          return (
            <Card
              key={bundle.name}
              variant="vellum"
              data-testid={`bundle-card-${bundle.name}`}
              className="flex flex-col gap-2.5 p-5"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Package size={17} className="text-primary" />
                  <span className="text-sm font-semibold text-foreground">{bundle.name}</span>
                  <Badge variant="glass" className="rounded-md tabular-nums">
                    {bundle.version}
                  </Badge>
                  <Badge
                    variant={
                      bundle.pending.length > 0
                        ? 'warning'
                        : bundle.enabled
                          ? 'success'
                          : 'secondary'
                    }
                    className="rounded-md"
                  >
                    {bundle.pending.length > 0
                      ? t('bundleApprovalNeeded')
                      : bundle.enabled
                        ? t('bundleRunning')
                        : t('bundleDisabled')}
                  </Badge>
                </div>

                <div className="flex items-center gap-1.5">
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
                <div className="text-xs text-destructive">{bundle.last_error}</div>
              )}

              {headlessModules.length > 0 && (
                <div
                  data-testid={`headless-modules-${bundle.name}`}
                  className="glass-pane-amethyst flex flex-col gap-1.5 rounded-xl px-3 py-2"
                >
                  <div className="text-xs text-muted-foreground">{t('bundleModules')} (headless)</div>
                  <div className="flex flex-wrap gap-1.5">
                    {headlessModules.map((modName) => (
                      <Badge key={modName} variant="outline" className="rounded-md font-mono">
                        {modName}
                      </Badge>
                    ))}
                  </div>
                </div>
              )}

              {bundle.approved.length > 0 && (
                <div className="text-xs text-muted-foreground">
                  {`${t('bundlePermissions')}: ${bundle.approved.join(', ')}`}
                </div>
              )}
            </Card>
          );
        })
      )}

      <BundleDialogs manager={mgr} />
    </div>
  );
}
