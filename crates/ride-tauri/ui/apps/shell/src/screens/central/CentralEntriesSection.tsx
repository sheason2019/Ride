import { ChevronRight, Globe } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { GlassSection, GlassSectionEmpty, GlassSectionHeader, formatCjkSpacing } from '@ride/ui';
import { resolveUiModuleTitle, type SyncedUiModule } from '../../state/hostTypes';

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

  return (
    <GlassSection
      variant="card"
      aria-label={t('entriesTitle')}
      data-testid="central-entries-section"
    >
      <GlassSectionHeader title={t('entriesTitle')} />

      {!connectionReady ? (
        <GlassSectionEmpty>
          <span data-testid="central-entries-empty">{t('entriesConnecting')}</span>
        </GlassSectionEmpty>
      ) : entries.length === 0 ? (
        <GlassSectionEmpty>
          <span data-testid="central-entries-empty">{t('entriesEmpty')}</span>
        </GlassSectionEmpty>
      ) : (
        entries.map((entry) => {
          const title = resolveUiModuleTitle(entry, i18n.language);
          const hasCustomTitle = title !== entry.id;
          return (
            <button
              key={entry.id}
              type="button"
              data-testid={`central-entry-${entry.storage_key}`}
              onClick={() => onOpenEntry(entry.id)}
              className="ride-pressable-row flex min-h-[52px] w-full cursor-pointer items-center gap-3 px-4 py-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
            >
              <span className="inline-flex size-5 shrink-0 items-center justify-center text-muted-foreground">
                <Globe size={16} strokeWidth={1.75} aria-hidden="true" />
              </span>

              <div className="min-w-0 flex-1">
                <div
                  className={
                    hasCustomTitle
                      ? 'truncate text-[14px] leading-snug font-medium text-foreground'
                      : 'break-all font-mono text-[13px] leading-snug font-medium text-foreground'
                  }
                >
                  {hasCustomTitle ? formatCjkSpacing(title) : entry.id}
                </div>
                <div className="mt-0.5 flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-muted-foreground tabular-nums">
                  {hasCustomTitle && <span className="break-all">{entry.id}</span>}
                  <span>{entry.version}</span>
                  <span className="shrink-0 rounded-full bg-muted/60 px-2 py-0.5 text-[10.5px]">
                    {entry.host_role === 'central' ? t('entryHostCentral') : t('entryHostPeer')}
                  </span>
                </div>
              </div>

              <ChevronRight
                size={15}
                aria-hidden="true"
                className="shrink-0 text-muted-foreground"
              />
            </button>
          );
        })
      )}
    </GlassSection>
  );
}
