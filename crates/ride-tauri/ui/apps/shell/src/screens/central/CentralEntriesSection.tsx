import { useEffect, useState } from 'react';
import { ArrowRight, ChevronRight, Globe } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Button, Dialog, GlassSection, formatCjkSpacing } from '@ride/ui';
import { resolveUiModuleTitle, type SyncedUiModule } from '../../state/hostTypes';
import { useBackHandler } from '../../state/backStack';

export interface CentralEntriesSectionProps {
  connectionReady: boolean;
  entries: SyncedUiModule[];
  onOpenEntry: (moduleId: string) => void;
}

export function CentralEntriesSection({
  connectionReady,
  entries,
  onOpenEntry,
}: CentralEntriesSectionProps) {
  const { t, i18n } = useTranslation();
  const [open, setOpen] = useState(false);
  const canEnter = connectionReady && entries.length > 0;

  useEffect(() => {
    if (open && !canEnter) {
      setOpen(false);
    }
  }, [canEnter, open]);

  useBackHandler(() => {
    setOpen(false);
    return true;
  }, open);

  return (
    <div
      data-testid="central-entries-section"
      className="flex min-w-0 flex-col gap-2"
    >
      <Button
        variant="default"
        size="lg"
        data-testid="central-enter-server-btn"
        disabled={!canEnter}
        className="w-full"
        trailingIcon={<ArrowRight size={15} />}
        onClick={() => setOpen(true)}
      >
        {t('enterServer')}
      </Button>

      {connectionReady && entries.length === 0 && (
        <p
          data-testid="central-entries-empty"
          className="m-0 px-1 text-center text-xs text-muted-foreground"
        >
          {t('entriesEmpty')}
        </p>
      )}

      <Dialog
        open={open}
        onOpenChange={setOpen}
        title={t('entriesTitle')}
        actions={
          <Button variant="tonal" onClick={() => setOpen(false)}>
            {t('close')}
          </Button>
        }
      >
        <div data-testid="central-entries-dialog" className="flex min-w-0 flex-col">
          <GlassSection variant="inset">
            {entries.map((entry) => {
              const title = resolveUiModuleTitle(entry, i18n.language);
              const hasCustomTitle = title !== entry.id;
              return (
                <button
                  key={entry.id}
                  type="button"
                  data-testid={`central-entry-${entry.storage_key}`}
                  onClick={() => {
                    setOpen(false);
                    onOpenEntry(entry.id);
                  }}
                  className="ride-pressable-row flex min-h-12 w-full cursor-pointer items-center gap-3 px-3.5 py-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                >
                  <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-xl bg-primary/12 text-primary">
                    <Globe size={16} strokeWidth={1.75} aria-hidden="true" />
                  </span>
                  <div className="min-w-0 flex-1">
                    <div
                      className={
                        hasCustomTitle
                          ? 'truncate text-sm leading-snug font-medium text-foreground'
                          : 'break-all font-mono text-[13px] leading-snug font-medium text-foreground'
                      }
                    >
                      {hasCustomTitle ? formatCjkSpacing(title) : entry.id}
                    </div>
                    {hasCustomTitle && (
                      <div className="mt-0.5 break-all font-mono text-[11px] text-muted-foreground">
                        {entry.id}
                      </div>
                    )}
                  </div>
                  <ChevronRight
                    size={15}
                    aria-hidden="true"
                    className="shrink-0 text-muted-foreground"
                  />
                </button>
              );
            })}
          </GlassSection>
        </div>
      </Dialog>
    </div>
  );
}
