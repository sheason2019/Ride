import type { RefObject } from 'react';
import { Plus } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Card, TextField } from '@ride/ui';
import type { BundleView } from '@ride/sdk';
import type { BundleManagerState } from '../modules/settings/useBundleManager';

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
        className="glass-pane-cobalt mb-3 flex flex-wrap items-center gap-2 rounded-2xl p-2.5"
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
