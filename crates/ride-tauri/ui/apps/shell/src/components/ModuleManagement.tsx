import { useTranslation } from 'react-i18next';
import { Badge, Button, cn } from '@ride/ui';
import type {
  ModuleView,
  PermissionDecision,
  PermissionDefinitionView,
  PermissionGrantView,
} from '../state/hostTypes';
import {
  describeModulePermission,
  hasPendingApprovals,
} from '../state/useModuleManager';

export function getModuleStatus(
  t: (k: string) => string,
  module: ModuleView,
  isIncompatible = false,
) {
  const hasError = Boolean(module.last_error);
  const hasWarning = isIncompatible || hasPendingApprovals(module);
  const dotClass = hasWarning
    ? 'bg-amber-500'
    : hasError
      ? 'bg-destructive'
      : module.enabled
        ? 'bg-emerald-500'
        : 'bg-slate-400 dark:bg-slate-500';
  const badgeVariant = hasWarning
    ? ('warning' as const)
    : hasError
      ? ('destructive' as const)
      : module.enabled
        ? ('success' as const)
        : ('secondary' as const);
  const label = isIncompatible
    ? t('moduleIncompatible')
    : hasPendingApprovals(module)
      ? t('moduleApprovalNeeded')
      : hasError
        ? t('moduleError')
        : module.enabled
          ? t('moduleRunning')
          : t('moduleDisabled');
  return { dotClass, badgeVariant, label, hasError };
}

const DEFAULT_DECISION_OPTIONS: readonly PermissionDecision[] = ['allow', 'ask', 'deny'];

export function ModuleExpandedDetails({
  requiredPermissions,
  definedPermissions = [],
  busy = false,
  onSetGrant,
  showEmptyPermissions = true,
  className,
}: {
  requiredPermissions: PermissionGrantView[];
  definedPermissions?: PermissionDefinitionView[];
  busy?: boolean;
  onSetGrant?: (permission: string, decision: PermissionDecision) => void;
  showEmptyPermissions?: boolean;
  className?: string;
}) {
  const { t } = useTranslation();
  const hasAny =
    requiredPermissions.length > 0 || definedPermissions.length > 0 || showEmptyPermissions;
  if (!hasAny) return null;

  const decisionLabel = (decision: PermissionDecision) =>
    decision === 'allow'
      ? t('modulePermissionDecisionAllow')
      : decision === 'ask'
        ? t('modulePermissionDecisionAsk')
        : t('modulePermissionDecisionDeny');

  const defaultPermLabel = (policy: string) =>
    policy === 'allow'
      ? 'allow'
      : policy === 'approve'
        ? 'approve'
        : 'reject';

  return (
    <div className={cn('flex flex-col gap-4 text-xs', className)}>
      <div className="flex flex-col gap-2">
        <div className="text-[11.5px] font-medium text-muted-foreground">
          {t('modulePermissions')}
        </div>
        {requiredPermissions.length > 0 ? (
          <ul
            data-testid="module-permissions-list"
            className="m-0 flex list-none flex-col gap-2 p-0"
          >
            {requiredPermissions.map((grant) => {
              const summary = describeModulePermission(t, grant.permission, grant.description);
              const effectiveDecision: PermissionDecision =
                grant.decision ??
                (grant.in_allow_list || grant.default_permission === 'allow'
                  ? 'allow'
                  : grant.default_permission === 'approve'
                    ? 'ask'
                    : 'deny');
              return (
                <li
                  key={grant.permission}
                  data-testid={`module-permission-row-${grant.permission}`}
                  className="flex flex-col gap-1.5 rounded-lg border border-glass-lead-line-subtle px-3 py-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                      <span className="break-all font-mono text-[11.5px] font-medium text-foreground select-text">
                        {grant.permission}
                      </span>
                      <Badge variant="secondary" className="font-mono text-[10.5px]">
                        {defaultPermLabel(grant.default_permission)}
                      </Badge>
                      {grant.in_allow_list && (
                        <Badge variant="success" className="font-mono text-[10.5px]">
                          allow-list
                        </Badge>
                      )}
                      {grant.optional && (
                        <Badge variant="secondary" className="text-[10.5px]">
                          {t('modulePermissionOptional')}
                        </Badge>
                      )}
                      {grant.pending && (
                        <Badge variant="warning" className="text-[10.5px]">
                          {t('moduleApprovalNeeded')}
                        </Badge>
                      )}
                    </div>
                    {onSetGrant && (
                      <div className="flex shrink-0 items-center gap-1">
                        {DEFAULT_DECISION_OPTIONS.map((option) => {
                          const active =
                            grant.decision === option ||
                            (!grant.decision && option === effectiveDecision);
                          const variant = active
                            ? option === 'deny'
                              ? 'destructive'
                              : 'cobalt'
                            : 'ghost';
                          return (
                            <Button
                              key={option}
                              variant={variant}
                              size="xs"
                              disabled={busy}
                              data-testid={`module-perm-${grant.permission}-${option}`}
                              onClick={() => onSetGrant(grant.permission, option)}
                            >
                              {decisionLabel(option)}
                            </Button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                  {summary !== grant.permission && (
                    <div className="leading-relaxed text-foreground/85">{summary}</div>
                  )}
                  {grant.reason && (
                    <div className="text-[11px] text-muted-foreground">{grant.reason}</div>
                  )}
                </li>
              );
            })}
          </ul>
        ) : (
          <div className="text-muted-foreground">{t('moduleNoPermissions')}</div>
        )}
      </div>

      {definedPermissions.length > 0 && (
        <div className="flex flex-col gap-2">
          <div className="text-[11.5px] font-medium text-muted-foreground">
            {t('moduleDefinedPermissions')}
          </div>
          <ul
            data-testid="module-defined-permissions-list"
            className="m-0 flex list-none flex-col gap-2 p-0"
          >
            {definedPermissions.map((def) => (
              <li
                key={def.id}
                className="flex flex-col gap-1 rounded-lg border border-glass-lead-line-subtle px-3 py-2"
              >
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="break-all font-mono text-[11.5px] font-medium text-foreground select-text">
                    {def.id}
                  </span>
                  <Badge variant="secondary" className="font-mono text-[10.5px]">
                    {def.mode}
                  </Badge>
                  <Badge variant="glass" className="font-mono text-[10.5px]">
                    {defaultPermLabel(def.default_permission)}
                  </Badge>
                </div>
                {def.description && (
                  <div className="leading-relaxed text-foreground/85">{def.description}</div>
                )}
                {def.allow_list && def.allow_list.length > 0 && (
                  <div className="flex flex-wrap gap-1 pt-0.5">
                    {def.allow_list.map((allowed) => (
                      <Badge key={allowed} variant="glass" className="font-mono text-[10.5px]">
                        {allowed}
                      </Badge>
                    ))}
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
