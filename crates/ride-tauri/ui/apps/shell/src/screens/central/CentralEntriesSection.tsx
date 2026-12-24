import { ChevronRight, Globe } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { GlassSection, GlassSectionEmpty, GlassSectionHeader } from '@ride/ui';
import type { SyncedUiModule } from '../../state/hostTypes';
import { formatEntryLabel } from '../../state/moduleRoutes';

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
  const { t } = useTranslation();

  return (
    <GlassSection
      variant="card"
      aria-label={t('entriesTitle')}
      data-testid="central-entries-section"
    >
      <GlassSectionHeader
        title={t('entriesTitle')}
        count={connectionReady ? entries.length : undefined}
        description={t('entriesDescription')}
      />

      {!connectionReady ? (
        <GlassSectionEmpty>
          <span data-testid="central-entries-empty">{t('entriesConnecting')}</span>
        </GlassSectionEmpty>
      ) : entries.length === 0 ? (
        <GlassSectionEmpty>
          <span data-testid="central-entries-empty">{t('entriesEmpty')}</span>
        </GlassSectionEmpty>
      ) : (
        entries.map((entry) => (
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
              <div className="flex items-center gap-2">
                <span className="truncate text-sm font-medium text-foreground">
                  {formatEntryLabel(entry.id)}
                </span>
                <span className="shrink-0 rounded-full bg-muted/60 px-2 py-0.5 font-mono text-[10.5px] text-muted-foreground">
                  {entry.host_role === 'central' ? t('entryHostCentral') : t('entryHostPeer')}
                </span>
              </div>
              <div className="mt-0.5 truncate font-mono text-[11.5px] text-muted-foreground">
                {entry.id}
              </div>
            </div>

            <ChevronRight
              size={15}
              aria-hidden="true"
              className="shrink-0 text-muted-foreground"
            />
          </button>
        ))
      )}
    </GlassSection>
  );
}
