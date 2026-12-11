import { ArrowUpCircle, Package, RefreshCw, RotateCcw, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, Button, Card, IconButton, Switch } from '@ride/ui';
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
          const isBusy = mgr.busyName === bundle.name;
          // Module switches answer to the bundle-level gate only: while the
          // bundle is off or still awaiting approval they are greyed, and
          // no module is exempt from its own switch.
          const gateClosed = !bundle.enabled || bundle.pending.length > 0;
          const moduleRows =
            bundle.module_views && bundle.module_views.length > 0
              ? bundle.module_views.map((m) => ({
                  name: m.name,
                  enabled: m.enabled,
                  badges: [
                    m.target === 'kernel' ? 'Kernel' : 'Client',
                    ...(m.has_ui ? ['UI'] : []),
                    ...(m.has_tui ? ['TUI'] : []),
                  ],
                }))
              : bundle.modules.map((name) => ({
                  name,
                  enabled: !(bundle.disabled_modules ?? []).includes(name),
                  badges: uiModSet.has(name) ? ['UI'] : [],
                }));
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
                modules={[]}
                showEmptyPermissions={false}
              />

              {moduleRows.length > 0 && (
                <div
                  data-testid={`bundle-modules-${bundle.name}`}
                  className="flex flex-col gap-1.5"
                >
                  <div className="text-[11.5px] font-medium text-muted-foreground">
                    {t('bundleModules')}
                  </div>
                  <div className="text-[11px] leading-relaxed text-muted-foreground">
                    {t('bundleModuleToggleHint')}
                  </div>
                  <ul data-testid="bundle-modules-list" className="m-0 flex list-none flex-col gap-1">
                    {moduleRows.map((mod) => {
                      const moduleBusy =
                        mgr.busyModuleKey === `${bundle.name}::${mod.name}`;
                      return (
                        <li
                          key={mod.name}
                          className="flex items-center justify-between gap-2"
                        >
                          <span className="flex min-w-0 flex-wrap items-center gap-1.5">
                            <span className="min-w-0 break-all font-mono text-[11px] leading-relaxed text-foreground/90">
                              {mod.name}
                            </span>
                            {mod.badges.map((badge) => (
                              <Badge key={badge} variant="glass" className="rounded-md">
                                {badge}
                              </Badge>
                            ))}
                          </span>
                          <Switch
                            aria-label={t('bundleModuleToggleLabel', { module: mod.name })}
                            checked={mod.enabled}
                            disabled={gateClosed || isBusy || moduleBusy}
                            title={
                              gateClosed ? t('bundleModuleToggleGateClosed') : undefined
                            }
                            onCheckedChange={(checked) =>
                              void mgr.handleToggleModule(bundle, mod.name, checked)
                            }
                          />
                        </li>
                      );
                    })}
                  </ul>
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
