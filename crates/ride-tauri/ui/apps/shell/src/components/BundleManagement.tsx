import type { RefObject } from 'react';
import { Plus } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Card, TextField, cn } from '@ride/ui';
import type { BundleView } from '@ride/sdk';
import {
  describeBundlePermission,
  type BundleManagerState,
} from '../modules/settings/useBundleManager';

export function getBundleStatus(
  t: (k: string) => string,
  bundle: BundleView,
  isIncompatible = false,
) {
  const hasWarning = isIncompatible || bundle.pending.length > 0 || Boolean(bundle.last_error);
  const dotClass = hasWarning
    ? 'bg-amber-500'
    : bundle.enabled
      ? 'bg-emerald-500'
      : 'bg-slate-400 dark:bg-slate-500';
  const badgeVariant =
    bundle.pending.length > 0
      ? ('warning' as const)
      : bundle.enabled
        ? ('success' as const)
        : ('secondary' as const);
  const label = isIncompatible
    ? t('bundleIncompatible')
    : bundle.pending.length > 0
      ? t('bundleApprovalNeeded')
      : bundle.enabled
        ? t('bundleRunning')
        : t('bundleDisabled');
  return { dotClass, badgeVariant, label };
}

export function BundleInstallBar({
  manager,
  variant = 'settings',
  inputRef,
}: {
  manager: BundleManagerState;
  variant?: 'daemon' | 'settings';
  inputRef?: RefObject<HTMLInputElement | null>;
}) {
  const { t } = useTranslation();
  const busy = manager.busyName === '__install__';
  const empty = !manager.specInput.trim();
  const isDaemon = variant === 'daemon';

  const content = (
    <>
      <TextField
        ref={inputRef}
        placeholder={t('bundleInstallSpecHint')}
        aria-label={t('bundleInstallSpecLabel')}
        value={manager.specInput}
        onChange={(e) => manager.setSpecInput(e.target.value)}
        onKeyDown={
          isDaemon
            ? (e) => {
                if (e.key === 'Enter' && !empty) {
                  void manager.handleInstallUrl();
                }
              }
            : undefined
        }
        containerClassName={isDaemon ? 'min-w-[200px] flex-1' : 'min-w-[220px] flex-1'}
      />
      <Button
        variant="filled"
        size={isDaemon ? 'sm' : undefined}
        disabled={empty || busy}
        data-testid="bundle-install-url-btn"
        className={isDaemon ? 'h-9 rounded-lg' : undefined}
        onClick={() => void manager.handleInstallUrl()}
      >
        {!isDaemon && <Plus size={15} />}
        <span>{t('bundleInstallAction')}</span>
      </Button>
      <Button
        variant={isDaemon ? 'outline' : 'tonal'}
        size={isDaemon ? 'sm' : undefined}
        disabled={busy}
        className={isDaemon ? 'h-9 rounded-lg' : undefined}
        onClick={() => void manager.handlePickZip()}
      >
        {t('bundleChooseLocalZip')}
      </Button>
    </>
  );

  if (isDaemon) {
    return (
      <div
        data-testid="daemon-install-bar"
        className="glass-mosaic-cobalt flex flex-wrap items-center gap-2 px-4 py-3"
      >
        {content}
      </div>
    );
  }

  return (
    <Card variant="cobalt" className="flex flex-wrap items-center gap-2 p-4">
      {content}
    </Card>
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
              className="m-0 flex list-disc flex-col gap-1 pl-4 leading-relaxed text-foreground/85 marker:text-muted-foreground/70"
            >
              {permissions.map((perm) => (
                <li key={perm}>{describeBundlePermission(t, perm)}</li>
              ))}
            </ul>
          ) : (
            <div className="text-muted-foreground/80">{t('bundleNoPermissions')}</div>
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
            className="m-0 grid list-disc grid-cols-1 gap-x-6 gap-y-1 pl-4 font-mono text-[11px] leading-relaxed text-foreground/80 marker:text-muted-foreground/60 sm:grid-cols-2"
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
