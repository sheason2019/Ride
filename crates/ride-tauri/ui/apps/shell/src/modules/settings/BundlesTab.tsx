import { useEffect, useMemo, useState } from 'react';
import { ArrowUpCircle, Package, Plus, RefreshCw, ShieldAlert, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Card,
  Dialog,
  IconButton,
  Switch,
  TextField,
  useToast,
} from '@ride/ui';
import type { BundleView, SyncedUiModule } from '@ride/sdk';
import type { HostBridge } from '../../state/hostBridge';

function describePermission(t: (k: string) => string, perm: string): string {
  switch (perm) {
    case 'host_fs':
    case 'HostFs':
      return t('bundlePermissionHostFs');
    case 'host_exec':
    case 'HostExec':
      return t('bundlePermissionHostExec');
    case 'host_env':
    case 'HostEnv':
      return t('bundlePermissionHostEnv');
    case 'host_net':
    case 'HostNet':
      return t('bundlePermissionHostNet');
    default:
      return perm;
  }
}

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
  const { showToast } = useToast();

  const [specInput, setSpecInput] = useState('');
  const [busyName, setBusyName] = useState<string | null>(null);
  const [approvalBundle, setApprovalBundle] = useState<BundleView | null>(null);
  const [removeTarget, setRemoveTarget] = useState<BundleView | null>(null);
  const [purgeData, setPurgeData] = useState(false);
  const [versionInfo, setVersionInfo] = useState<string | null>(null);

  useEffect(() => {
    void bridge
      .bundleVersion?.()
      .then((info) => {
        const c = info?.client as { version?: string; git_sha?: string } | undefined;
        if (c?.version) {
          setVersionInfo(`client ${c.version}${c.git_sha ? ` (${c.git_sha.slice(0, 7)})` : ''}`);
        }
      })
      .catch(() => {});
  }, [bridge]);

  const uiModuleNamesByBundle = useMemo(() => {
    const map = new Map<string, Set<string>>();
    for (const u of uiModules) {
      const set = map.get(u.bundle) ?? new Set<string>();
      set.add(u.module);
      map.set(u.bundle, set);
    }
    return map;
  }, [uiModules]);

  const promptPendingApproval = (report: {
    name: string;
    version: string;
    pending: string[];
  }) => {
    if (report.pending && report.pending.length > 0) {
      setApprovalBundle({
        name: report.name,
        version: report.version,
        enabled: false,
        declared: report.pending,
        approved: [],
        pending: report.pending,
        modules: [],
        essential: false,
        order: 0,
        source: null,
        installed_at: '',
        last_error: null,
      });
    }
  };

  const handleInstallUrl = async () => {
    const spec = specInput.trim();
    if (!spec) return;
    setBusyName('__install__');
    try {
      const report = await bridge.bundleInstallUrl(spec, []);
      setSpecInput('');
      showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
      await onRefreshBundles();
      promptPendingApproval(report);
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handlePickZip = async () => {
    setBusyName('__install__');
    try {
      const picked = await bridge.pickBundleZip();
      if (!picked) return;
      const report =
        picked.path && bridge.bundleInstallPath
          ? await bridge.bundleInstallPath(picked.path, [])
          : picked.bytes
            ? await bridge.bundleInstallBytes(picked.bytes, [])
            : null;
      if (report) {
        showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
        await onRefreshBundles();
        promptPendingApproval(report);
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleToggle = async (bundle: BundleView) => {
    if (!bundle.enabled && bundle.pending.length > 0) {
      setApprovalBundle(bundle);
      return;
    }
    setBusyName(bundle.name);
    try {
      const report = await bridge.bundleSetEnabled(bundle.name, !bundle.enabled, bundle.approved);
      showToast(
        report.enabled
          ? t('bundleEnabledNotice', { name: bundle.name })
          : t('bundleDisabledNotice', { name: bundle.name }),
        'info',
      );
      await onRefreshBundles();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleApprove = async () => {
    if (!approvalBundle) return;
    setBusyName(approvalBundle.name);
    try {
      const all = Array.from(new Set([...approvalBundle.approved, ...approvalBundle.pending]));
      await bridge.bundleSetEnabled(approvalBundle.name, true, all);
      showToast(t('bundleEnabledNotice', { name: approvalBundle.name }), 'success');
      setApprovalBundle(null);
      await onRefreshBundles();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleUpgrade = async (bundle: BundleView) => {
    setBusyName(bundle.name);
    try {
      const report = await bridge.bundleUpgrade?.(bundle.name, bundle.approved);
      if (report?.warnings?.some((w) => w.includes('up to date'))) {
        showToast(t('bundleAlreadyUpToDate', { name: bundle.name }), 'info');
      } else {
        showToast(t('bundleUpgradedNotice', { name: bundle.name }), 'success');
      }
      await onRefreshBundles();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  const handleRemove = async () => {
    if (!removeTarget) return;
    setBusyName(removeTarget.name);
    try {
      await bridge.bundleRemove?.(removeTarget.name, purgeData);
      showToast(t('bundleRemovedNotice', { name: removeTarget.name }), 'info');
      setRemoveTarget(null);
      setPurgeData(false);
      await onRefreshBundles();
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    } finally {
      setBusyName(null);
    }
  };

  return (
    <div data-testid="settings-bundles-tab" className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <div className="text-sm font-semibold text-foreground">{t('bundlesTitle')}</div>
          <div className="text-xs text-muted-foreground">{t('bundlesDescription')}</div>
        </div>
        <div className="flex items-center gap-2">
          {versionInfo && (
            <span className="font-mono text-xs text-muted-foreground">{versionInfo}</span>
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
      <Card variant="glass" className="flex flex-wrap items-center gap-2 p-4">
        <TextField
          placeholder={t('bundleInstallSpecHint')}
          aria-label={t('bundleInstallSpecLabel')}
          value={specInput}
          onChange={(e) => setSpecInput(e.target.value)}
          containerClassName="min-w-[220px] flex-1"
        />
        <Button
          variant="filled"
          disabled={!specInput.trim() || busyName === '__install__'}
          data-testid="bundle-install-url-btn"
          onClick={() => void handleInstallUrl()}
        >
          <Plus size={15} />
          <span>{t('bundleInstallAction')}</span>
        </Button>
        <Button
          variant="tonal"
          disabled={busyName === '__install__'}
          onClick={() => void handlePickZip()}
        >
          {t('bundleChooseLocalZip')}
        </Button>
      </Card>

      {bundles.length === 0 ? (
        <Card variant="glass" className="text-sm text-muted-foreground">
          {t('bundlesEmpty')}
        </Card>
      ) : (
        bundles.map((bundle) => {
          const uiModSet = uiModuleNamesByBundle.get(bundle.name) ?? new Set<string>();
          const headlessModules = bundle.modules.filter((m) => !uiModSet.has(m));
          const isBusy = busyName === bundle.name;
          return (
            <Card
              key={bundle.name}
              variant="glass"
              data-testid={`bundle-card-${bundle.name}`}
              className="flex flex-col gap-2.5 p-5"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div className="flex flex-wrap items-center gap-2">
                  <Package size={17} className="text-primary" />
                  <span className="text-sm font-semibold text-foreground">{bundle.name}</span>
                  <Badge variant="glass">{bundle.version}</Badge>
                  <Badge
                    variant={
                      bundle.pending.length > 0
                        ? 'warning'
                        : bundle.enabled
                          ? 'success'
                          : 'secondary'
                    }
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
                    <Button variant="filled" size="xs" onClick={() => setApprovalBundle(bundle)}>
                      {t('bundleApprove')}
                    </Button>
                  )}
                  <Button
                    variant="tonal"
                    size="xs"
                    disabled={isBusy}
                    onClick={() => void handleToggle(bundle)}
                  >
                    {bundle.enabled ? t('bundleDisable') : t('bundleApproveAndEnable')}
                  </Button>
                  <IconButton
                    label={t('bundleUpgrade')}
                    disabled={isBusy}
                    onClick={() => void handleUpgrade(bundle)}
                    className="size-8 rounded-lg"
                  >
                    <ArrowUpCircle size={15} />
                  </IconButton>
                  <IconButton
                    label={t('bundleRemove')}
                    disabled={isBusy}
                    onClick={() => setRemoveTarget(bundle)}
                    className="size-8 rounded-lg hover:bg-destructive/12 hover:text-destructive"
                  >
                    <Trash2 size={15} />
                  </IconButton>
                </div>
              </div>

              {bundle.last_error && (
                <div className="text-xs text-destructive">{bundle.last_error}</div>
              )}

              {/* Declarative metadata for headless backend modules without UI */}
              {headlessModules.length > 0 && (
                <div
                  data-testid={`headless-modules-${bundle.name}`}
                  className="glass-subtle flex flex-col gap-1.5 rounded-xl px-3 py-2"
                >
                  <div className="text-xs text-muted-foreground">{t('bundleModules')} (headless)</div>
                  <div className="flex flex-wrap gap-1.5">
                    {headlessModules.map((modName) => (
                      <Badge key={modName} variant="outline">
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

      {/* Approval Dialog */}
      <Dialog
        open={approvalBundle !== null}
        onOpenChange={(open) => {
          if (!open) setApprovalBundle(null);
        }}
        icon={<ShieldAlert size={22} />}
        title={t('bundleApprovalTitle', { name: approvalBundle?.name ?? '' })}
        description={t('bundleApprovalBody', {
          name: approvalBundle?.name ?? '',
          version: approvalBundle?.version ?? '',
        })}
        actions={
          <>
            <Button variant="ghost" onClick={() => setApprovalBundle(null)}>
              {t('bundleCancel')}
            </Button>
            <Button variant="filled" onClick={() => void handleApprove()}>
              {t('bundleApproveAndEnable')}
            </Button>
          </>
        }
      >
        <div className="flex flex-wrap gap-1.5">
          {(approvalBundle?.pending ?? []).map((perm) => (
            <Badge key={perm} variant="glass">
              {describePermission(t, perm)}
            </Badge>
          ))}
        </div>
      </Dialog>

      {/* Remove Dialog */}
      <Dialog
        open={removeTarget !== null}
        onOpenChange={(open) => {
          if (!open) {
            setRemoveTarget(null);
            setPurgeData(false);
          }
        }}
        title={t('bundleRemoveTitle', { name: removeTarget?.name ?? '' })}
        description={t('bundleRemoveBody')}
        actions={
          <>
            <Button variant="ghost" onClick={() => setRemoveTarget(null)}>
              {t('cancel')}
            </Button>
            <Button variant="destructive" onClick={() => void handleRemove()}>
              {t('bundleRemove')}
            </Button>
          </>
        }
      >
        <label className="flex items-center justify-between gap-3 rounded-xl border border-border/70 px-3 py-2.5 cursor-pointer">
          <span className="text-sm text-foreground">{t('bundlePurgeData')}</span>
          <Switch checked={purgeData} onCheckedChange={setPurgeData} />
        </label>
      </Dialog>
    </div>
  );
}
