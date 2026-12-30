import { useTranslation } from 'react-i18next';
import { Button, Dialog, ProgressRing, Switch } from '@ride/ui';
import type { ModuleManagerState } from '../state/useModuleManager';
import { useBackHandler } from '../state/backStack';

export function ModuleDialogs({ manager }: { manager: ModuleManagerState }) {
  const { t } = useTranslation();
  const {
    busyName,
    removeTarget,
    setRemoveTarget,
    purgeData,
    setPurgeData,
    handleRemove,
  } = manager;

  const removing = removeTarget !== null && busyName === removeTarget.id;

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
  );
}
