import { useEffect, useState, type ReactNode } from 'react';
import { Eye, EyeOff, RotateCcw, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  GlassSection,
  GlassSectionHeader,
  IconButton,
  TextField,
} from '@ride/ui';
import {
  formatCjkSpacing,
  type IntegrationEntry,
} from './schemaTypes';

export interface IntegrationDraft {
  apiKey: string;
  clear: boolean;
}

export interface OfficialIntegrationsSectionProps {
  integrations: IntegrationEntry[];
  drafts: Record<string, IntegrationDraft>;
  onChangeDraft: (id: string, next: IntegrationDraft) => void;
  dirty: boolean;
  banner?: ReactNode;
  sectionRef?: (el: HTMLElement | null) => void;
  scrollMarginTop?: string;
}

export function OfficialIntegrationsSection({
  integrations,
  drafts,
  onChangeDraft,
  dirty,
  banner,
  sectionRef,
  scrollMarginTop,
}: OfficialIntegrationsSectionProps) {
  const { t } = useTranslation();
  const [revealedIds, setRevealedIds] = useState<Record<string, boolean>>({});

  useEffect(() => {
    if (Object.keys(drafts).length === 0) {
      setRevealedIds({});
    }
  }, [drafts]);

  if (integrations.length === 0) return null;

  const configuredCount = integrations.filter((item) => item.configured).length;
  const dirtyBadge = dirty ? (
    <span className="rounded-full bg-primary/12 px-2 py-0.5 text-[11px] font-medium text-primary">
      {t('unsavedChanges')}
    </span>
  ) : undefined;

  return (
    <GlassSection
      ref={sectionRef}
      variant="card"
      data-testid="config-section-integrations"
      style={scrollMarginTop ? { scrollMarginTop } : undefined}
    >
      <GlassSectionHeader
        headingAs="h2"
        title={formatCjkSpacing(t('integrationsTitle'))}
        count={configuredCount}
        badge={dirtyBadge}
        description={formatCjkSpacing(t('integrationsDescription'))}
      />

      {banner && <div className="px-4 py-3">{banner}</div>}

      {integrations.map((entry) => {
        const draft = drafts[entry.id] ?? { apiKey: '', clear: false };
        const revealed = draft.apiKey.length > 0 && Boolean(revealedIds[entry.id]);
        const placeholder = draft.clear
          ? formatCjkSpacing(t('integrationClearedPending'))
          : entry.configured
            ? formatCjkSpacing(
                entry.key_hint
                  ? t('secretConfiguredPlaceholder', { hint: entry.key_hint })
                  : t('secretConfiguredNoHintPlaceholder'),
              )
            : formatCjkSpacing(t('integrationKeyPlaceholder'));

        return (
          <div
            key={entry.id}
            data-testid={`integration-row-${entry.id}`}
            className="flex flex-col gap-2.5 px-4 py-3.5"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <span className="truncate text-sm font-medium text-foreground">
                  {formatCjkSpacing(entry.name)}
                </span>
                {draft.clear ? (
                  <span className="rounded-full bg-destructive/12 px-2 py-0.5 text-[11px] font-medium text-destructive">
                    {formatCjkSpacing(t('integrationClearedPending'))}
                  </span>
                ) : entry.configured ? (
                  <span className="inline-flex items-center gap-1.5 rounded-full bg-primary/12 px-2 py-0.5 text-[11px] font-medium text-primary">
                    <span>{formatCjkSpacing(t('integrationConfigured'))}</span>
                    {entry.key_hint && (
                      <span className="font-mono text-[11px] opacity-85">{entry.key_hint}</span>
                    )}
                  </span>
                ) : (
                  <span className="rounded-full bg-muted/60 px-2 py-0.5 text-[11px] text-muted-foreground">
                    {formatCjkSpacing(t('integrationNotConfigured'))}
                  </span>
                )}
              </div>

              {entry.configured && (
                draft.clear ? (
                  <Button
                    type="button"
                    variant="tonal"
                    size="xs"
                    data-testid={`integration-undo-clear-${entry.id}`}
                    onClick={() => {
                      setRevealedIds((prev) => ({ ...prev, [entry.id]: false }));
                      onChangeDraft(entry.id, { apiKey: '', clear: false });
                    }}
                  >
                    <RotateCcw size={12} />
                    <span>{formatCjkSpacing(t('integrationUndoClear'))}</span>
                  </Button>
                ) : (
                  <Button
                    type="button"
                    variant="tonal"
                    size="xs"
                    data-testid={`integration-clear-${entry.id}`}
                    onClick={() => {
                      setRevealedIds((prev) => ({ ...prev, [entry.id]: false }));
                      onChangeDraft(entry.id, { apiKey: '', clear: true });
                    }}
                  >
                    <Trash2 size={12} />
                    <span>{formatCjkSpacing(t('integrationClear'))}</span>
                  </Button>
                )
              )}
            </div>

            {entry.models.length > 0 && (
              <div className="flex flex-wrap gap-1.5">
                {entry.models.map((model) => (
                  <span
                    key={model.name}
                    className="rounded-md bg-muted/50 px-1.5 py-0.5 font-mono text-[11px] text-muted-foreground"
                  >
                    {model.name}
                  </span>
                ))}
              </div>
            )}

            <TextField
              type={revealed ? 'text' : 'password'}
              data-testid={`integration-key-input-${entry.id}`}
              placeholder={placeholder}
              value={draft.apiKey}
              onChange={(e) => {
                const nextKey = e.target.value;
                if (nextKey.length === 0) {
                  setRevealedIds((prev) => ({ ...prev, [entry.id]: false }));
                }
                onChangeDraft(entry.id, { apiKey: nextKey, clear: false });
              }}
              trailingIcon={
                draft.apiKey.length > 0 ? (
                  <IconButton
                    variant="ghost"
                    size="xs"
                    label={revealed ? t('hideSecret') : t('showSecret')}
                    onClick={() =>
                      setRevealedIds((prev) => ({
                        ...prev,
                        [entry.id]: !prev[entry.id],
                      }))
                    }
                  >
                    {revealed ? <EyeOff size={14} /> : <Eye size={14} />}
                  </IconButton>
                ) : undefined
              }
            />
          </div>
        );
      })}
    </GlassSection>
  );
}
