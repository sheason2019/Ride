import { ShieldAlert } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, Button, Dialog, ProgressRing, Switch } from '@ride/ui';
import {
  describeModulePermission,
  type ModuleManagerState,
} from '../state/useModuleManager';
import { useBackHandler } from '../state/backStack';

export function ModuleDialogs({ manager }: { manager: ModuleManagerState }) {
  const { t } = useTranslation();
  const {
    approvalModule,
    approveError,
    busyName,
    setApprovalModule,
    handleApprove,
    removeTarget,
    setRemoveTarget,
    purgeData,
    setPurgeData,
    handleRemove,
  } = manager;

  const downloadSummary = approvalModule?.downloadInfo
    ? `${Math.ceil(approvalModule.downloadInfo.missingBytes / 1024)} KB / ${Math.ceil(approvalModule.downloadInfo.totalBytes / 1024)} KB`
    : null;
  const approving = approvalModule !== null && busyName === approvalModule.id;
  const removing = removeTarget !== null && busyName === removeTarget.id;
  const pendingPerms = approvalModule?.pendingPermissions ?? [];

  // A non-dismissible busy approval consumes back without closing, so the
  // press cannot fall through and unwind the page underneath the dialog.
  useBackHandler(
    () => {
      if (!approving) {
        setApprovalModule(null);
      }
      return true;
    },
    approvalModule !== null,
  );

  useBackHandler(
    () => {
      if (!removing) {
        setRemoveTarget(null);
        setPurgeData(false);
      }
      return true;
    },
    removeTarget !== null,
  );

  return (
    <>
      <Dialog
        open={approvalModule !== null}
        onOpenChange={(open) => {
          if (!open && !approving) setApprovalModule(null);
        }}
        dismissible={!approving}
        icon={<ShieldAlert size={22} />}
        title={t('moduleApprovalTitle', { name: approvalModule?.id ?? '' })}
        description={t('moduleApprovalBody', {
          name: approvalModule?.id ?? '',
          version: approvalModule?.version ?? '',
        })}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={approving}
              onClick={() => setApprovalModule(null)}
            >
              {t('moduleCancel')}
            </Button>
            <Button
              variant="default"
              size="default"
              data-testid="module-approve-confirm-btn"
              disabled={approving}
              leadingIcon={approving ? <ProgressRing size={14} /> : undefined}
              onClick={() => void handleApprove()}
            >
              {t('moduleApproveAndEnable')}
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
          <div className="flex flex-col gap-1.5">
            {pendingPerms.map((perm) => {
              const meta = approvalModule?.permissionDetails?.[perm];
              const summary = describeModulePermission(t, perm, meta?.description);
              const showSeparateId = summary !== perm;
              return (
                <div
                  key={perm}
                  className="flex flex-col gap-0.5 rounded-lg border border-glass-lead-line-subtle px-3 py-2 text-xs"
                >
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Badge variant="glass" className="rounded-md font-mono text-[11px]">
                      {perm}
                    </Badge>
                    {meta?.default_permission && (
                      <Badge variant="secondary" className="font-mono text-[10.5px]">
                        {meta.default_permission}
                      </Badge>
                    )}
                  </div>
                  {showSeparateId && (
                    <div className="text-foreground/90">{summary}</div>
                  )}
                  {meta?.reason && (
                    <div className="text-[11px] text-muted-foreground">{meta.reason}</div>
                  )}
                </div>
              );
            })}
          </div>
          {approveError && (
            <p
              role="alert"
              data-testid="module-approval-error"
              className="m-0 text-xs leading-relaxed text-destructive"
            >
              {approveError}
            </p>
          )}
        </div>
      </Dialog>

      <Dialog
        open={removeTarget !== null}
        dismissible={!removing}
        onOpenChange={(open) => {
          if (!open && !removing) {
            setRemoveTarget(null);
            setPurgeData(false);
          }
        }}
        title={t('moduleRemoveTitle', { name: removeTarget?.id ?? '' })}
        description={t('moduleRemoveBody')}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={removing}
              onClick={() => {
                setRemoveTarget(null);
                setPurgeData(false);
              }}
            >
              {t('cancel')}
            </Button>
            <Button
              variant="destructive"
              data-testid="module-remove-confirm-btn"
              disabled={removing}
              leadingIcon={removing ? <ProgressRing size={14} /> : undefined}
              onClick={() => void handleRemove()}
            >
              {t('moduleRemove')}
            </Button>
          </>
        }
      >
        <label className="flex items-center justify-between gap-3 rounded-lg border border-glass-lead-line-subtle px-3 py-2.5 cursor-pointer">
          <span className="text-sm text-foreground">{t('modulePurgeData')}</span>
          <Switch checked={purgeData} disabled={removing} onCheckedChange={setPurgeData} />
        </label>
      </Dialog>
    </>
  );
}
