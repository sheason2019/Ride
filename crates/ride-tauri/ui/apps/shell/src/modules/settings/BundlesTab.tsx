import { useEffect, useMemo, useState } from 'react';
import { ArrowUpCircle, Package, Plus, RefreshCw, ShieldAlert, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Card, Chip, Dialog, IconButton, TextField, useToast } from '@ride/ui';
import type { BundleView, SyncedUiModule } from '@ride/sdk';
import type { HostBridge } from '../../state/hostBridge';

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
    void bridge.bundleVersion?.().then((info) => {
      const c = info?.client as { version?: string; git_sha?: string } | undefined;
      if (c?.version) {
        setVersionInfo(`client ${c.version}${c.git_sha ? ` (${c.git_sha.slice(0, 7)})` : ''}`);
      }
    }).catch(() => {});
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

  const handleInstallUrl = async () => {
    const spec = specInput.trim();
    if (!spec) return;
    setBusyName('__install__');
    try {
      const report = await bridge.bundleInstallUrl(spec, []);
      setSpecInput('');
      showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
      await onRefreshBundles();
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
      const report = picked.path && bridge.bundleInstallPath
        ? await bridge.bundleInstallPath(picked.path, [])
        : picked.bytes
          ? await bridge.bundleInstallBytes(picked.bytes, [])
          : null;
      if (report) {
        showToast(t('bundleInstalledNotice', { name: report.name }), 'success');
        await onRefreshBundles();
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
    <div data-testid="settings-bundles-tab" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: '8px' }}>
        <div>
          <div style={{ fontSize: 'var(--md-sys-typescale-title-medium-size)', fontWeight: 500 }}>
            {t('bundlesTitle')}
          </div>
          <div style={{ fontSize: '13px', color: 'var(--md-sys-color-on-surface-variant)' }}>
            {t('bundlesDescription')}
          </div>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
          {versionInfo && (
            <span style={{ fontSize: '12px', color: 'var(--md-sys-color-on-surface-variant)' }}>
              {versionInfo}
            </span>
          )}
          <IconButton label={t('bundlesRefresh')} onClick={() => void onRefreshBundles()}>
            <RefreshCw size={16} />
          </IconButton>
        </div>
      </div>

      {/* Install row */}
      <Card variant="outlined" style={{ display: 'flex', gap: '8px', flexWrap: 'wrap', alignItems: 'center' }}>
        <TextField
          placeholder={t('bundleInstallSpecHint')}
          aria-label={t('bundleInstallSpecLabel')}
          value={specInput}
          onChange={(e) => setSpecInput(e.target.value)}
          style={{ flex: 1, minWidth: '220px' }}
        />
        <Button
          variant="filled"
          disabled={!specInput.trim() || busyName === '__install__'}
          data-testid="bundle-install-url-btn"
          onClick={() => void handleInstallUrl()}
        >
          <Plus size={16} />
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
        <Card variant="filled">{t('bundlesEmpty')}</Card>
      ) : (
        bundles.map((bundle) => {
          const uiModSet = uiModuleNamesByBundle.get(bundle.name) ?? new Set<string>();
          const headlessModules = bundle.modules.filter((m) => !uiModSet.has(m));
          const isBusy = busyName === bundle.name;
          return (
            <Card
              key={bundle.name}
              variant="filled"
              data-testid={`bundle-card-${bundle.name}`}
              style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}
            >
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '8px', flexWrap: 'wrap' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap' }}>
                  <Package size={18} />
                  <span style={{ fontWeight: 500 }}>{bundle.name}</span>
                  <Chip variant="assist">{bundle.version}</Chip>
                  <Chip
                    variant="assist"
                    selected={bundle.enabled}
                  >
                    {bundle.pending.length > 0
                      ? t('bundleApprovalNeeded')
                      : bundle.enabled
                        ? t('bundleRunning')
                        : t('bundleDisabled')}
                  </Chip>
                </div>

                <div style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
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
                  >
                    <ArrowUpCircle size={16} />
                  </IconButton>
                  <IconButton
                    label={t('bundleRemove')}
                    disabled={isBusy}
                    onClick={() => setRemoveTarget(bundle)}
                  >
                    <Trash2 size={16} />
                  </IconButton>
                </div>
              </div>

              {bundle.last_error && (
                <div style={{ fontSize: '12.5px', color: 'var(--md-sys-color-error)' }}>
                  {bundle.last_error}
                </div>
              )}

              {/* Declarative metadata for headless backend modules without UI */}
              {headlessModules.length > 0 && (
                <div
                  data-testid={`headless-modules-${bundle.name}`}
                  style={{
                    padding: '8px 12px',
                    borderRadius: '10px',
                    background: 'var(--md-sys-color-surface-container-low)',
                    display: 'flex',
                    flexDirection: 'column',
                    gap: '6px',
                  }}
                >
                  <div style={{ fontSize: '12px', color: 'var(--md-sys-color-on-surface-variant)' }}>
                    {t('bundleModules')} (headless)
                  </div>
                  <div style={{ display: 'flex', flexWrap: 'wrap', gap: '6px' }}>
                    {headlessModules.map((modName) => (
                      <Chip key={modName} variant="assist">
                        {modName}
                      </Chip>
                    ))}
                  </div>
                </div>
              )}

              {bundle.approved.length > 0 && (
                <div style={{ fontSize: '12px', color: 'var(--md-sys-color-on-surface-variant)' }}>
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
            <Button variant="text" onClick={() => setApprovalBundle(null)}>
              {t('bundleCancel')}
            </Button>
            <Button variant="filled" onClick={() => void handleApprove()}>
              {t('bundleApproveAndEnable')}
            </Button>
          </>
        }
      >
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
          {(approvalBundle?.pending ?? []).map((perm) => (
            <Chip key={perm} variant="assist">
              {perm}
            </Chip>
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
            <Button variant="text" onClick={() => setRemoveTarget(null)}>
              {t('cancel')}
            </Button>
            <Button variant="filled" onClick={() => void handleRemove()}>
              {t('bundleRemove')}
            </Button>
          </>
        }
      >
        <label style={{ display: 'flex', alignItems: 'center', gap: '8px', cursor: 'pointer' }}>
          <input
            type="checkbox"
            checked={purgeData}
            onChange={(e) => setPurgeData(e.target.checked)}
          />
          <span>{t('bundlePurgeData')}</span>
        </label>
      </Dialog>
    </div>
  );
}
