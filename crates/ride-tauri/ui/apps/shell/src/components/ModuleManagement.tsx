import { useTranslation } from 'react-i18next';
import { cn } from '@ride/ui';
import type { ModuleView } from '../state/hostTypes';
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

export function ModuleExpandedDetails({
  permissions,
  provides = [],
  showEmptyPermissions = true,
  className,
}: {
  permissions: string[];
  provides?: string[];
  showEmptyPermissions?: boolean;
  className?: string;
}) {
  const { t } = useTranslation();
  const hasPermissions = permissions.length > 0 || showEmptyPermissions;
  const hasProvides = provides.length > 0;
  if (!hasPermissions && !hasProvides) return null;

  return (
    <div className={cn('flex flex-col gap-3.5 text-xs', className)}>
      {hasPermissions && (
        <div className="flex flex-col gap-1.5">
          <div className="text-[11.5px] font-medium text-muted-foreground">
            {t('modulePermissions')}
          </div>
          {permissions.length > 0 ? (
            <ul
              data-testid="module-permissions-list"
              className="m-0 flex list-disc flex-col gap-1 pl-4 leading-relaxed text-foreground/90 marker:text-muted-foreground"
            >
              {permissions.map((perm) => (
                <li key={perm}>{describeModulePermission(t, perm)}</li>
              ))}
            </ul>
          ) : (
            <div className="text-muted-foreground">{t('moduleNoPermissions')}</div>
          )}
        </div>
      )}

      {hasProvides && (
        <div data-testid="module-provides-list" className="flex flex-col gap-1.5">
          <div className="text-[11.5px] font-medium text-muted-foreground">
            {t('moduleProvides')}
          </div>
          <ul className="m-0 flex list-disc flex-col gap-1 pl-4 font-mono text-[11px] leading-relaxed text-foreground/90 marker:text-muted-foreground">
            {provides.map((iface) => (
              <li key={iface} className="break-words">
                {iface}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
