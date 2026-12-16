import { useTranslation } from 'react-i18next';
import { cn } from '@ride/ui';
import type { BundleView } from '@ride/sdk';
import {
  describeBundlePermission,
  hasPendingApprovals,
} from '../modules/settings/useBundleManager';

export function getBundleStatus(
  t: (k: string) => string,
  bundle: BundleView,
  isIncompatible = false,
) {
  const hasError = Boolean(bundle.last_error);
  const hasWarning = isIncompatible || hasPendingApprovals(bundle);
  const dotClass = hasWarning
    ? 'bg-amber-500'
    : hasError
      ? 'bg-destructive'
      : bundle.enabled
        ? 'bg-emerald-500'
        : 'bg-slate-400 dark:bg-slate-500';
  const badgeVariant = hasWarning
    ? ('warning' as const)
    : hasError
      ? ('destructive' as const)
      : bundle.enabled
        ? ('success' as const)
        : ('secondary' as const);
  const label = isIncompatible
    ? t('bundleIncompatible')
    : hasPendingApprovals(bundle)
      ? t('bundleApprovalNeeded')
      : hasError
        ? t('bundleError')
        : bundle.enabled
          ? t('bundleRunning')
          : t('bundleDisabled');
  return { dotClass, badgeVariant, label, hasError };
}

export function BundleExpandedDetails({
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
            {t('bundlePermissions')}
          </div>
          {permissions.length > 0 ? (
            <ul
              data-testid="bundle-permissions-list"
              className="m-0 flex list-disc flex-col gap-1 pl-4 leading-relaxed text-foreground/90 marker:text-muted-foreground"
            >
              {permissions.map((perm) => (
                <li key={perm}>{describeBundlePermission(t, perm)}</li>
              ))}
            </ul>
          ) : (
            <div className="text-muted-foreground">{t('bundleNoPermissions')}</div>
          )}
        </div>
      )}

      {hasProvides && (
        <div data-testid="bundle-provides-list" className="flex flex-col gap-1.5">
          <div className="text-[11.5px] font-medium text-muted-foreground">
            {t('bundleModules')}
          </div>
          <ul className="m-0 grid list-disc grid-cols-1 gap-x-6 gap-y-1 pl-4 font-mono text-[11px] leading-relaxed text-foreground/90 marker:text-muted-foreground sm:grid-cols-2">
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
