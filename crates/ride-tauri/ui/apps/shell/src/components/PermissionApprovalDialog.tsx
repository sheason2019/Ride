import { useState } from 'react';
import { ShieldAlert } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Badge, Button, Dialog, ProgressRing, useToast } from '@ride/ui';
import type { PendingApprovalRequest, RuntimeApprovalDecision } from '../state/hostTypes';
import { asHostFailure } from '../state/hostBridge';
import { describeModulePermission } from '../state/useModuleManager';
import { useBackHandler } from '../state/backStack';

export function PermissionApprovalDialog({
  pending,
  onResolve,
}: {
  pending: PendingApprovalRequest[];
  onResolve: (requestId: string, decision: RuntimeApprovalDecision) => Promise<void>;
}) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [busyDecision, setBusyDecision] = useState<RuntimeApprovalDecision | null>(null);
  const current = pending[0] ?? null;

  const submit = async (decision: RuntimeApprovalDecision) => {
    if (!current || busyDecision) return;
    setBusyDecision(decision);
    try {
      await onResolve(current.request_id, decision);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setBusyDecision(null);
    }
  };

  useBackHandler(
    () => {
      if (!busyDecision && current) {
        void submit('deny_once');
      }
      return true;
    },
    current !== null,
  );

  const summary = current
    ? describeModulePermission(t, current.permission, current.description)
    : '';
  const chain = current?.call_chain && current.call_chain.length > 1 ? current.call_chain : null;

  return (
    <Dialog
      open={current !== null}
      onOpenChange={(open) => {
        if (!open && !busyDecision && current) {
          void submit('deny_once');
        }
      }}
      dismissible={!busyDecision}
      icon={<ShieldAlert size={22} />}
      title={
        pending.length > 1
          ? `${t('runtimeApprovalTitle')} (1/${pending.length})`
          : t('runtimeApprovalTitle')
      }
      description={t('runtimeApprovalDescription')}
      actions={
        <div className="flex flex-wrap items-center justify-end gap-2">
          <Button
            variant="destructive"
            size="sm"
            data-testid="runtime-perm-deny-always"
            disabled={busyDecision !== null}
            leadingIcon={busyDecision === 'deny_always' ? <ProgressRing size={13} /> : undefined}
            onClick={() => void submit('deny_always')}
          >
            {t('runtimeApprovalDenyAlways')}
          </Button>
          <Button
            variant="tonal"
            size="sm"
            data-testid="runtime-perm-deny-once"
            disabled={busyDecision !== null}
            leadingIcon={busyDecision === 'deny_once' ? <ProgressRing size={13} /> : undefined}
            onClick={() => void submit('deny_once')}
          >
            {t('runtimeApprovalDenyOnce')}
          </Button>
          <Button
            variant="tonal"
            size="sm"
            data-testid="runtime-perm-allow-always"
            disabled={busyDecision !== null}
            leadingIcon={busyDecision === 'allow_always' ? <ProgressRing size={13} /> : undefined}
            onClick={() => void submit('allow_always')}
          >
            {t('runtimeApprovalAllowAlways')}
          </Button>
          <Button
            variant="cobalt"
            size="sm"
            data-testid="runtime-perm-allow-once"
            disabled={busyDecision !== null}
            leadingIcon={busyDecision === 'allow_once' ? <ProgressRing size={13} /> : undefined}
            onClick={() => void submit('allow_once')}
          >
            {t('runtimeApprovalAllowOnce')}
          </Button>
        </div>
      }
    >
      {current && (
        <div
          data-testid="runtime-permission-dialog"
          className="flex flex-col gap-2.5 text-xs"
        >
          <div className="flex flex-col gap-1.5 rounded-lg border border-glass-lead-line-subtle px-3 py-2.5">
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <span className="text-muted-foreground">{t('runtimeApprovalCaller')}</span>
              <span className="break-all font-mono text-[11.5px] font-medium text-foreground select-text">
                {current.caller}
              </span>
            </div>
            {chain && (
              <div className="flex flex-col gap-0.5">
                <span className="text-muted-foreground">{t('runtimeApprovalCallChain')}</span>
                <span
                  data-testid="runtime-perm-call-chain"
                  className="break-all font-mono text-[11px] text-foreground/85 select-text"
                >
                  {chain.join(' → ')}
                </span>
              </div>
            )}
            <div className="flex flex-wrap items-baseline justify-between gap-2">
              <span className="text-muted-foreground">{t('runtimeApprovalProvider')}</span>
              <span className="break-all font-mono text-[11.5px] text-foreground/90 select-text">
                {current.provider}
              </span>
            </div>
            <div className="flex flex-col gap-1 pt-0.5">
              <span className="text-muted-foreground">{t('runtimeApprovalPermission')}</span>
              <div className="flex flex-wrap items-center gap-1.5">
                <Badge variant="glass" className="rounded-md font-mono text-[11px]">
                  {current.permission}
                </Badge>
              </div>
              {summary !== current.permission && (
                <div className="leading-relaxed text-foreground/90">{summary}</div>
              )}
              {current.reason && (
                <div className="text-[11px] text-muted-foreground">{current.reason}</div>
              )}
            </div>
          </div>

          {current.detail && (
            <div className="flex flex-col gap-1">
              <span className="text-[11.5px] font-medium text-muted-foreground">
                {t('runtimeApprovalDetail')}
              </span>
              <div
                data-testid="runtime-perm-detail"
                className="max-h-36 overflow-auto rounded-lg border border-glass-lead-line-subtle px-3 py-2 font-mono text-[11.5px] leading-relaxed break-all text-foreground select-text"
              >
                {current.detail}
              </div>
            </div>
          )}
        </div>
      )}
    </Dialog>
  );
}
