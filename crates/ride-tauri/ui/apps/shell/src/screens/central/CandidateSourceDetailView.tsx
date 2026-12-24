import { ArrowLeft } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  DRILL_SLIDE_VARIANTS,
  IconButton,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import type { CandidateSourceView } from '../../state/hostTypes';
import { useBackHandler } from '../../state/backStack';

export interface CandidateSourceDetailViewProps {
  source: CandidateSourceView;
  drillDirection: number;
  busy: boolean;
  onBack: () => void;
  onToggleEnabled: (enabled: boolean) => void;
  onUnsubscribe: () => void;
}

export function CandidateSourceDetailView({
  source,
  drillDirection,
  busy,
  onBack,
  onToggleEnabled,
  onUnsubscribe,
}: CandidateSourceDetailViewProps) {
  const { t } = useTranslation();

  useBackHandler(() => {
    onBack();
    return true;
  }, true);

  const dotClass = !source.enabled
    ? 'bg-slate-400 dark:bg-slate-500'
    : source.last_error
      ? 'bg-destructive'
      : 'bg-emerald-500';
  const stateLabel = !source.enabled
    ? t('candidateSourceDisabled')
    : source.last_error
      ? t('candidateSourceError')
      : t('candidateSourceActive');
  const hasError = Boolean(source.enabled && source.last_error);

  return (
    <m.section
      key={`candidate-source-${source.reference}`}
      data-testid="candidate-source-detail-view"
      custom={drillDirection}
      variants={DRILL_SLIDE_VARIANTS}
      initial="initial"
      animate="animate"
      exit="exit"
      className="mx-auto grid w-full max-w-[620px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
    >
      <div className="flex min-w-0 flex-col justify-end gap-5 pb-6">
        <header
          data-testid="candidate-source-detail-header"
          className="flex min-w-0 items-center gap-3 px-1"
        >
          <Tooltip>
            <TooltipTrigger
              render={
                <IconButton
                  variant="tonal"
                  size="default"
                  label={t('backLabel')}
                  title=""
                  data-testid="candidate-source-detail-back-btn"
                  onClick={onBack}
                >
                  <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
                </IconButton>
              }
            />
            <TooltipContent side="top">{t('backLabel')}</TooltipContent>
          </Tooltip>

          <div className="min-w-0 flex-1">
            <h1 className="m-0 break-words text-[20px] leading-snug font-medium tracking-tight text-foreground select-text sm:text-[22px]">
              {source.name}
            </h1>
            <div className="mt-0.5 break-all font-mono text-[12px] text-muted-foreground select-text">
              {source.reference}
            </div>
          </div>
        </header>
      </div>

      <section
        aria-label={source.name}
        data-testid="candidate-source-detail-card"
        className="glass-pane-card min-w-0 divide-y divide-glass-lead-line-subtle overflow-hidden rounded-2xl"
      >
        <div className="flex min-w-0 flex-col gap-2.5 px-4 py-3.5">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <span
              className={cn(
                'inline-flex items-center gap-1.5 text-xs',
                hasError ? 'font-medium text-destructive' : 'text-foreground',
              )}
            >
              <span aria-hidden="true" className={cn('size-1.5 rounded-full', dotClass)} />
              <span>{stateLabel}</span>
            </span>
            <Badge variant="secondary">
              {formatCjkSpacing(t('candidateSourceModulesCount', { count: source.module_count }))}
            </Badge>
          </div>
          {source.description && (
            <p className="m-0 text-xs leading-relaxed text-muted-foreground">
              {source.description}
            </p>
          )}
          {source.last_error && (
            <div className="text-xs text-destructive select-text">{source.last_error}</div>
          )}
        </div>

        <div className="flex min-w-0 flex-col gap-3 px-4 py-3.5 text-xs">
          <div className="flex flex-col gap-1">
            <div className="text-[11.5px] font-medium text-muted-foreground">
              {t('candidateSourceReference')}
            </div>
            <div className="break-all font-mono text-[12px] text-foreground select-text">
              {source.reference}
            </div>
          </div>

          {source.digest && (
            <div className="flex flex-col gap-1">
              <div className="text-[11.5px] font-medium text-muted-foreground">
                {t('candidateSourceDigest')}
              </div>
              <div className="break-all font-mono text-[11.5px] text-muted-foreground select-text">
                {source.digest}
              </div>
            </div>
          )}

          {(source.fetched_at || source.updated_at) && (
            <div className="flex flex-col gap-1">
              <div className="text-[11.5px] font-medium text-muted-foreground">
                {t('candidateSourceLastFetched')}
              </div>
              <div className="font-mono text-[11.5px] text-muted-foreground tabular-nums select-text">
                {source.fetched_at ?? source.updated_at}
              </div>
            </div>
          )}
        </div>

        <div
          data-testid="candidate-source-detail-actions"
          className="flex flex-wrap items-center justify-end gap-2 px-4 py-3"
        >
          <Button
            variant={source.enabled ? 'tonal' : 'cobalt'}
            size="sm"
            data-testid="candidate-source-detail-toggle-btn"
            disabled={busy}
            onClick={() => onToggleEnabled(!source.enabled)}
          >
            {source.enabled ? t('moduleDisable') : t('moduleEnable')}
          </Button>
          <Button
            variant="destructive"
            size="sm"
            data-testid={`candidate-source-remove-${source.reference}`}
            disabled={busy}
            onClick={onUnsubscribe}
          >
            {t('candidateSourceRemove')}
          </Button>
        </div>
      </section>

      <div className="flex flex-col items-center justify-start pt-4" />
    </m.section>
  );
}
