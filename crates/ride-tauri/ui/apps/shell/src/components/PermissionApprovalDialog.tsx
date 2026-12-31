import { useState } from 'react';
import { ShieldAlert, SlidersHorizontal } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  GlassSection,
  ProgressRing,
  cn,
  formatCjkSpacing,
  useToast,
} from '@ride/ui';
import type {
  PendingApprovalRequest,
  PermissionGuideNotice,
  RuntimeApprovalDecision,
} from '../state/hostTypes';
import { asHostFailure } from '../state/hostBridge';
import { describeModulePermission, shortModuleName } from '../state/useModuleManager';
import { useBackHandler } from '../state/backStack';

export function PermissionApprovalDialog({
  pending,
  guide = null,
  onResolve,
  onOpenSettings,
  onDismissGuide,
}: {
  pending: PendingApprovalRequest[];
  guide?: PermissionGuideNotice | null;
  onResolve: (requestId: string, decision: RuntimeApprovalDecision) => Promise<void>;
  onOpenSettings?: (callerId: string, permission: string) => void;
  onDismissGuide?: () => void;
}) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [busyDecision, setBusyDecision] = useState<RuntimeApprovalDecision | null>(null);
  const current = pending[0] ?? null;
  const activeGuide = current === null ? guide : null;
  const active = current ?? activeGuide;
  const isGuideOnly = current === null && activeGuide !== null;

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

  const handleOpenSettings = async () => {
    if (!active || busyDecision || !onOpenSettings) return;
    if (current) {
      const { caller, permission, request_id } = current;
      setBusyDecision('deny_once');
      try {
        await onResolve(request_id, 'deny_once');
      } catch (err) {
        showToast(asHostFailure(err).message, 'error');
      } finally {
        setBusyDecision(null);
      }
      onOpenSettings(caller, permission);
      return;
    }
    if (activeGuide) {
      const { caller, permission } = activeGuide;
      onDismissGuide?.();
      onOpenSettings(caller, permission);
    }
  };

  useBackHandler(
    () => {
      if (!busyDecision) {
        if (current) {
          void submit('deny_once');
        } else if (activeGuide) {
          onDismissGuide?.();
        }
      }
      return true;
    },
    active !== null,
  );

  const summary = active
    ? formatCjkSpacing(describeModulePermission(t, active.permission, active.description))
    : '';
  const isRawPermission = active !== null && summary === active.permission;
  const shortCaller = active ? shortModuleName(active.caller) : '';
  const trimmedReason = active?.reason?.trim() ?? '';
  const distinctReason =
    trimmedReason.length > 0 &&
    trimmedReason !== summary &&
    trimmedReason !== (active?.description?.trim() ?? '')
      ? formatCjkSpacing(trimmedReason)
      : null;

  return (
    <Dialog
      open={active !== null}
      onOpenChange={(open) => {
        if (!open && !busyDecision) {
          if (current) {
            void submit('deny_once');
          } else if (activeGuide) {
            onDismissGuide?.();
          }
        }
      }}
      dismissible={!busyDecision}
    >
      <DialogContent
        showCloseButton={false}
        className="max-w-[min(410px,calc(100vw-2rem))]! gap-5 p-6"
      >
        {active && (
          <div
            data-testid={isGuideOnly ? 'permission-guide-dialog' : 'runtime-permission-dialog'}
            className="flex min-w-0 flex-col gap-5"
          >
            {!isGuideOnly && pending.length > 1 && (
              <Badge
                variant="secondary"
                className="absolute top-4 right-4 font-mono text-[11px] tabular-nums"
              >
                1 / {pending.length}
              </Badge>
            )}

            <div className="flex flex-col items-center gap-3 text-center">
              <div
                aria-hidden="true"
                className="inline-flex size-11 items-center justify-center rounded-2xl bg-primary/12 text-primary"
              >
                <ShieldAlert size={22} strokeWidth={1.8} />
              </div>

              <DialogHeader className="items-center gap-1.5 text-center">
                <DialogTitle
                  className={cn(
                    'text-[17px] leading-snug font-semibold tracking-tight text-foreground',
                    isRawPermission && 'break-all font-mono text-[15px]',
                  )}
                >
                  {summary}
                </DialogTitle>
                <DialogDescription className="flex flex-col items-center gap-0.5 text-[13px] leading-snug text-muted-foreground">
                  <span>
                    <span className="font-mono font-medium text-foreground">{shortCaller}</span>{' '}
                    {isGuideOnly ? t('runtimeApprovalGuideVerb') : t('runtimeApprovalRequestVerb')}
                  </span>
                  {active.caller !== shortCaller && (
                    <span className="break-all font-mono text-[11px] text-muted-foreground/75 select-text">
                      {active.caller}
                    </span>
                  )}
                </DialogDescription>
              </DialogHeader>
            </div>

            <GlassSection variant="inset" className="text-xs">
              {active.detail && (
                <div className="flex flex-col gap-1 px-3.5 py-3">
                  <span className="text-[11px] font-medium text-muted-foreground">
                    {t('runtimeApprovalDetail')}
                  </span>
                  <div
                    data-testid="runtime-perm-detail"
                    className="max-h-36 overflow-auto font-mono text-[12.5px] leading-relaxed break-all text-foreground select-text"
                  >
                    {active.detail}
                  </div>
                </div>
              )}
              <div className="flex flex-col gap-1 px-3.5 py-2.5">
                <span className="break-all font-mono text-[11.5px] font-medium text-foreground/90 select-text">
                  {active.permission}
                </span>
                {distinctReason && (
                  <div className="leading-relaxed text-muted-foreground">{distinctReason}</div>
                )}
              </div>
            </GlassSection>

            {isGuideOnly ? (
              <div className="flex flex-col gap-2">
                {onOpenSettings && (
                  <Button
                    variant="cobalt"
                    size="lg"
                    className="w-full"
                    data-testid="permission-guide-open-settings"
                    leadingIcon={<SlidersHorizontal size={14} />}
                    onClick={() => void handleOpenSettings()}
                  >
                    {t('runtimeApprovalOpenSettings')}
                  </Button>
                )}
                <Button
                  variant="tonal"
                  size="default"
                  className="w-full"
                  data-testid="permission-guide-dismiss"
                  onClick={() => onDismissGuide?.()}
                >
                  {t('dialogClose')}
                </Button>
              </div>
            ) : (
              <div className="flex flex-col gap-2">
                <Button
                  variant="default"
                  size="lg"
                  className="w-full"
                  data-testid="runtime-perm-allow-once"
                  disabled={busyDecision !== null}
                  leadingIcon={
                    busyDecision === 'allow_once' ? <ProgressRing size={14} /> : undefined
                  }
                  onClick={() => void submit('allow_once')}
                >
                  {t('runtimeApprovalAllowOnce')}
                </Button>
                <Button
                  variant="cobalt"
                  size="lg"
                  className="w-full"
                  data-testid="runtime-perm-allow-always"
                  disabled={busyDecision !== null}
                  leadingIcon={
                    busyDecision === 'allow_always' ? <ProgressRing size={14} /> : undefined
                  }
                  onClick={() => void submit('allow_always')}
                >
                  {t('runtimeApprovalAllowAlways')}
                </Button>
                <div className="grid grid-cols-2 gap-2 pt-0.5">
                  <Button
                    variant="tonal"
                    size="default"
                    className="w-full"
                    data-testid="runtime-perm-deny-once"
                    disabled={busyDecision !== null}
                    leadingIcon={
                      busyDecision === 'deny_once' ? <ProgressRing size={13} /> : undefined
                    }
                    onClick={() => void submit('deny_once')}
                  >
                    {t('runtimeApprovalDenyOnce')}
                  </Button>
                  <Button
                    variant="destructive"
                    size="default"
                    className="w-full"
                    data-testid="runtime-perm-deny-always"
                    disabled={busyDecision !== null}
                    leadingIcon={
                      busyDecision === 'deny_always' ? <ProgressRing size={13} /> : undefined
                    }
                    onClick={() => void submit('deny_always')}
                  >
                    {t('runtimeApprovalDenyAlways')}
                  </Button>
                </div>
                {onOpenSettings && (
                  <div className="flex justify-center pt-1">
                    <Button
                      variant="ghost"
                      size="xs"
                      className="text-xs text-muted-foreground hover:text-foreground"
                      data-testid="runtime-perm-open-settings"
                      disabled={busyDecision !== null}
                      leadingIcon={<SlidersHorizontal size={12} />}
                      onClick={() => void handleOpenSettings()}
                    >
                      {t('runtimeApprovalOpenSettings')}
                    </Button>
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
