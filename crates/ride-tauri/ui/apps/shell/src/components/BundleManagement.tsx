import { useTranslation } from 'react-i18next';
import { Badge, Button, Switch, cn } from '@ride/ui';
import type { BundleView } from '@ride/sdk';
import {
  describeBundlePermission,
  hasPendingModules,
  type BundleManagerState,
} from '../modules/settings/useBundleManager';

export function getBundleStatus(
  t: (k: string) => string,
  bundle: BundleView,
  isIncompatible = false,
) {
  const hasError = Boolean(bundle.last_error);
  const hasWarning = isIncompatible || hasPendingModules(bundle.pending_modules);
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
    : hasPendingModules(bundle.pending_modules)
      ? t('bundleApprovalNeeded')
      : hasError
        ? t('bundleError')
        : bundle.enabled
          ? t('bundleRunning')
          : t('bundleDisabled');
  return { dotClass, badgeVariant, label, hasError };
}

export function BundleModuleSwitchList({
  bundle,
  manager,
}: {
  bundle: BundleView;
  manager: BundleManagerState;
}) {
  const { t } = useTranslation();
  const uiModSet = manager.uiModuleNamesByBundle.get(bundle.name) ?? new Set<string>();
  const moduleRows =
    bundle.module_views && bundle.module_views.length > 0
      ? bundle.module_views.map((m) => ({
          name: m.name,
          enabled: m.enabled,
          approved: m.approved ?? [],
          pending: m.pending ?? bundle.pending_modules?.[m.name] ?? [],
          badges: [
            m.target === 'kernel' ? 'Kernel' : 'Client',
            ...(m.has_ui ? ['UI'] : []),
            ...(m.has_tui ? ['TUI'] : []),
          ],
        }))
      : bundle.modules.map((name) => {
          const pending = bundle.pending_modules?.[name] ?? [];
          return {
            name,
            enabled: !(bundle.disabled_modules ?? []).includes(name) && pending.length === 0,
            approved: [],
            pending,
            badges: uiModSet.has(name) ? ['UI'] : [],
          };
        });

  if (moduleRows.length === 0) return null;

  return (
    <div data-testid={`bundle-modules-${bundle.name}`} className="flex flex-col gap-1.5">
      <div className="text-[11.5px] font-medium text-muted-foreground">{t('bundleModules')}</div>
      <div className="text-[11px] leading-relaxed text-muted-foreground">
        {t('bundleModuleToggleHint')}
      </div>
      <ul data-testid="bundle-modules-list" className="m-0 flex list-none flex-col gap-1.5">
        {moduleRows.map((mod) => {
          const moduleBusy = manager.busyModuleKey === `${bundle.name}::${mod.name}`;
          const isPending = mod.pending.length > 0;
          return (
            <li key={mod.name} className="flex flex-col gap-1">
              <div className="flex items-center justify-between gap-2">
                <span className="flex min-w-0 flex-wrap items-center gap-1.5">
                  <span className="min-w-0 break-all font-mono text-[11px] leading-relaxed text-foreground/90">
                    {mod.name}
                  </span>
                  {mod.badges.map((badge) => (
                    <Badge key={badge} variant="glass" className="rounded-md">
                      {badge}
                    </Badge>
                  ))}
                  {isPending && (
                    <Badge variant="warning" className="rounded-md">
                      {t('bundleModulePendingApproval')}
                    </Badge>
                  )}
                </span>
                <span className="flex shrink-0 items-center gap-2">
                  {isPending && (
                    <Button
                      variant="cobalt"
                      size="sm"
                      data-testid={`bundle-module-approve-${mod.name}`}
                      disabled={manager.busyName === bundle.name || moduleBusy}
                      onClick={() => void manager.handleToggleModule(bundle, mod.name, true)}
                    >
                      {t('bundleModuleApprove')}
                    </Button>
                  )}
                  <Switch
                    aria-label={t('bundleModuleToggleLabel', { module: mod.name })}
                    checked={mod.enabled}
                    disabled={manager.busyName === bundle.name || moduleBusy}
                    onCheckedChange={(checked) =>
                      void manager.handleToggleModule(bundle, mod.name, checked)
                    }
                  />
                </span>
              </div>
              {(mod.approved.length > 0 || mod.pending.length > 0) && (
                <div className="flex flex-wrap gap-1 pl-1">
                  {mod.approved.map((perm) => (
                    <Badge key={`approved-${perm}`} variant="glass" className="rounded-md text-[10px]">
                      {describeBundlePermission(t, perm)}
                    </Badge>
                  ))}
                  {mod.pending.map((perm) => (
                    <Badge key={`pending-${perm}`} variant="warning" className="rounded-md text-[10px]">
                      {describeBundlePermission(t, perm)}
                    </Badge>
                  ))}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

export function BundleExpandedDetails({
  permissions,
  modules,
  modulesLabel,
  modulesTestId,
  showEmptyPermissions = true,
  className,
}: {
  permissions: string[];
  modules: string[];
  modulesLabel?: string;
  modulesTestId?: string;
  showEmptyPermissions?: boolean;
  className?: string;
}) {
  const { t } = useTranslation();
  const hasPermissions = permissions.length > 0 || showEmptyPermissions;
  const hasModules = modules.length > 0;
  if (!hasPermissions && !hasModules) return null;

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

      {hasModules && (
        <div data-testid={modulesTestId} className="flex flex-col gap-1.5">
          <div className="text-[11.5px] font-medium text-muted-foreground">
            {modulesLabel ?? t('bundleModules')}
          </div>
          <ul
            data-testid="bundle-modules-list"
            className="m-0 grid list-disc grid-cols-1 gap-x-6 gap-y-1 pl-4 font-mono text-[11px] leading-relaxed text-foreground/90 marker:text-muted-foreground sm:grid-cols-2"
          >
            {modules.map((modName) => (
              <li key={modName} className="break-words">
                {modName}
              </li>
            ))}
          </ul>
        </div>
      )}
    </div>
  );
}
