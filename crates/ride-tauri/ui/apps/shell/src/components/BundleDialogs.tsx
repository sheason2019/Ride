import { ShieldAlert } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, Button, Dialog, ProgressRing, Switch } from '@ride/ui';
import {
  bundlePendingEntries,
  describeBundlePermission,
  type BundleManagerState,
} from '../modules/settings/useBundleManager';
import { useBackHandler } from '../state/backStack';

export function BundleDialogs({ manager }: { manager: BundleManagerState }) {
  const { t } = useTranslation();
  const {
    approvalBundle,
    selectedApprovalModules,
    toggleApprovalModule,
    approveError,
    busyName,
    setApprovalBundle,
    handleApprove,
    removeTarget,
    setRemoveTarget,
    purgeData,
    setPurgeData,
    handleRemove,
  } = manager;

  const downloadSummary = approvalBundle?.downloadInfo
    ? `${Math.ceil(approvalBundle.downloadInfo.missingBytes / 1024)} KB / ${Math.ceil(approvalBundle.downloadInfo.totalBytes / 1024)} KB`
    : null;
  const approving = approvalBundle !== null && busyName === approvalBundle.name;
  const pendingEntries = bundlePendingEntries(approvalBundle?.pendingModules);
  const showModuleSwitches = !approvalBundle?.singleModule && pendingEntries.length > 1;

  // A non-dismissible busy approval consumes back without closing, so the
  // press cannot fall through and unwind the page underneath the dialog.
  useBackHandler(
    () => {
      if (!approving) {
        setApprovalBundle(null);
      }
      return true;
    },
    approvalBundle !== null,
  );

  useBackHandler(
    () => {
      setRemoveTarget(null);
      setPurgeData(false);
      return true;
    },
    removeTarget !== null,
  );

  return (
    <>
      <Dialog
        open={approvalBundle !== null}
        onOpenChange={(open) => {
          if (!open && !approving) setApprovalBundle(null);
        }}
        dismissible={!approving}
        icon={<ShieldAlert size={22} />}
        title={t('bundleApprovalTitle', { name: approvalBundle?.name ?? '' })}
        description={t('bundleApprovalBody', {
          name: approvalBundle?.name ?? '',
          version: approvalBundle?.version ?? '',
        })}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={approving}
              onClick={() => setApprovalBundle(null)}
            >
              {t('bundleCancel')}
            </Button>
            <Button
              variant="default"
              size="default"
              data-testid="bundle-approve-confirm-btn"
              disabled={approving}
              leadingIcon={approving ? <ProgressRing size={14} /> : undefined}
              onClick={() => void handleApprove()}
            >
              {t('bundleApproveAndEnable')}
            </Button>
          </>
        }
      >
        <div className="flex flex-col gap-2">
          {downloadSummary && (
            <div className="font-mono text-xs text-muted-foreground tabular-nums">
              {downloadSummary}
            </div>
          )}
          <div className="flex flex-col gap-2">
            {pendingEntries.map(([modName, perms]) => (
              <div
                key={modName}
                data-testid={`approval-module-${modName}`}
                className="flex flex-col gap-1.5 rounded-lg border border-glass-lead-line-subtle bg-glass-inset px-3 py-2"
              >
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-xs font-medium text-foreground">{modName}</span>
                  {showModuleSwitches && (
                    <Switch
                      aria-label={t('bundleModuleToggleLabel', { module: modName })}
                      checked={selectedApprovalModules[modName] !== false}
                      disabled={approving}
                      onCheckedChange={(checked) => toggleApprovalModule(modName, checked)}
                    />
                  )}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {perms.map((perm) => (
                    <Badge key={perm} variant="glass" className="rounded-md">
                      {describeBundlePermission(t, perm)}
                    </Badge>
                  ))}
                </div>
              </div>
            ))}
          </div>
          {approveError && (
            <p
              role="alert"
              data-testid="bundle-approval-error"
              className="m-0 text-xs leading-relaxed text-destructive"
            >
              {approveError}
            </p>
          )}
        </div>
      </Dialog>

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
            <Button
              variant="tonal"
              onClick={() => {
                setRemoveTarget(null);
                setPurgeData(false);
              }}
            >
              {t('cancel')}
            </Button>
            <Button
              variant="destructive"
              data-testid="bundle-remove-confirm-btn"
              onClick={() => void handleRemove()}
            >
              {t('bundleRemove')}
            </Button>
          </>
        }
      >
        <label className="flex items-center justify-between gap-3 rounded-lg border border-border/70 px-3 py-2.5 cursor-pointer">
          <span className="text-sm text-foreground">{t('bundlePurgeData')}</span>
          <Switch checked={purgeData} onCheckedChange={setPurgeData} />
        </label>
      </Dialog>
    </>
  );
}
