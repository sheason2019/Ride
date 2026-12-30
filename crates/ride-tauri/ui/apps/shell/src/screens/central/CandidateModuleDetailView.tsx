import { useState } from 'react';
import { ArrowLeft, Layers, Package } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  DRILL_SLIDE_VARIANTS,
  Dialog,
  GlassSection,
  IconButton,
  ProgressRing,
  Switch,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import type { CandidateModuleView, ModuleView } from '../../state/hostTypes';
import { useBackHandler } from '../../state/backStack';
import { describeModulePermission } from '../../state/useModuleManager';

export interface CandidateModuleDetailViewProps {
  module: CandidateModuleView;
  installedModule: ModuleView | null;
  drillDirection: number;
  busy: boolean;
  error?: string;
  canRemove: boolean;
  onBack: () => void;
  onInstall: () => void;
  onRemove: (purge: boolean) => Promise<void>;
}

export function CandidateModuleDetailView({
  module,
  installedModule,
  drillDirection,
  busy,
  error,
  canRemove,
  onBack,
  onInstall,
  onRemove,
}: CandidateModuleDetailViewProps) {
  const { t } = useTranslation();
  const [removeOpen, setRemoveOpen] = useState(false);
  const [purgeData, setPurgeData] = useState(false);
  const [removing, setRemoving] = useState(false);

  useBackHandler(() => {
    if (removeOpen) {
      if (!removing) setRemoveOpen(false);
      return true;
    }
    onBack();
    return true;
  }, true);

  const isInstalled = module.status === 'installed' || module.status === 'update_available';
  const canInstallOrUpdate =
    module.status === 'not_installed' || module.status === 'update_available';
  const removable =
    canRemove && isInstalled && !(installedModule?.essential ?? false);
  const permissions = module.permissions ?? [];
  const tags = module.tags ?? [];
  const shellEntries = Object.entries(module.shells ?? {});

  const statusMeta =
    module.status === 'installed'
      ? { dotClass: 'bg-emerald-500', label: t('candidateStatusInstalled') }
      : module.status === 'update_available'
        ? { dotClass: 'bg-sky-500', label: t('candidateStatusUpdate') }
        : module.status === 'incompatible'
          ? { dotClass: 'bg-amber-500', label: t('candidateStatusIncompatible') }
          : { dotClass: 'bg-slate-400 dark:bg-slate-500', label: t('candidateStatusNotInstalled') };

  const versionRange =
    module.status === 'update_available' && module.installed_version
      ? `${module.installed_version} -> ${module.version}`
      : null;

  const handleConfirmRemove = async () => {
    if (removing) return;
    setRemoving(true);
    try {
      await onRemove(purgeData);
      setRemoveOpen(false);
      setPurgeData(false);
    } finally {
      setRemoving(false);
    }
  };

  return (
    <>
      <m.section
        key={`candidate-module-${module.id}`}
        data-testid="candidate-module-detail-view"
        custom={drillDirection}
        variants={DRILL_SLIDE_VARIANTS}
        initial="initial"
        animate="animate"
        exit="exit"
        className="mx-auto grid w-full max-w-[620px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
      >
        <div className="flex min-w-0 flex-col justify-end gap-5 pb-6">
          <header
            data-testid="candidate-module-detail-header"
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
                    data-testid="candidate-module-detail-back-btn"
                    onClick={onBack}
                  >
                    <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
                  </IconButton>
                }
              />
              <TooltipContent side="top">{t('backLabel')}</TooltipContent>
            </Tooltip>

            <div className="min-w-0 flex-1">
              <div className="flex min-w-0 items-center gap-2">
                {module.is_meta ? (
                  <span
                    title={t('candidateMetaBadge')}
                    aria-label={t('candidateMetaBadge')}
                    className="inline-flex shrink-0 items-center text-primary"
                  >
                    <Layers size={18} aria-hidden="true" />
                  </span>
                ) : (
                  <span
                    aria-hidden="true"
                    className="inline-flex shrink-0 items-center text-muted-foreground"
                  >
                    <Package size={18} />
                  </span>
                )}
                <h1 className="m-0 min-w-0 break-words text-[20px] leading-snug font-medium tracking-tight text-foreground select-text sm:text-[22px]">
                  {module.name}
                </h1>
              </div>
              <div className="mt-0.5 break-all font-mono text-[12px] text-muted-foreground select-text">
                {module.id}
              </div>
            </div>
          </header>
        </div>

        <GlassSection
          variant="card"
          aria-label={module.name}
          data-testid="candidate-module-detail-card"
        >
          <div className="flex min-w-0 flex-col gap-2.5 px-4 py-3.5">
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <span className="inline-flex items-center gap-1.5 text-xs text-foreground">
                <span aria-hidden="true" className={cn('size-1.5 rounded-full', statusMeta.dotClass)} />
                <span>{statusMeta.label}</span>
              </span>
              <span className="font-mono text-xs text-muted-foreground tabular-nums">
                {versionRange ?? module.version}
              </span>
              {module.is_meta && (
                <Badge variant="secondary">{t('candidateMetaBadge')}</Badge>
              )}
            </div>
            {module.summary && (
              <p className="m-0 text-xs leading-relaxed text-muted-foreground">
                {module.summary}
              </p>
            )}
            {error && (
              <div
                role="alert"
                data-testid="candidate-module-detail-error"
                className="text-xs text-destructive select-text"
              >
                {error}
              </div>
            )}
          </div>

          <div className="flex min-w-0 flex-col gap-3 px-4 py-3.5 text-xs">
            <div className="flex flex-col gap-1">
              <div className="text-[11.5px] font-medium text-muted-foreground">
                {t('moduleProtocolLabel')}
              </div>
              <div className="font-mono text-[12px] text-foreground tabular-nums select-text">
                {module.protocol}
              </div>
            </div>

            {shellEntries.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <div className="text-[11.5px] font-medium text-muted-foreground">
                  {t('moduleShellCompatLabel')}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {shellEntries.map(([shellId, req]) => (
                    <Badge key={shellId} variant="secondary" className="font-mono tabular-nums">
                      {shellId} {req}
                    </Badge>
                  ))}
                </div>
              </div>
            )}

            <div className="flex flex-col gap-1">
              <div className="text-[11.5px] font-medium text-muted-foreground">
                {t('candidateSourceReference')}
              </div>
              <div className="break-all font-mono text-[12px] text-foreground select-text">
                {module.reference}
              </div>
            </div>

            <div className="flex flex-col gap-1">
              <div className="text-[11.5px] font-medium text-muted-foreground">
                {t('candidateModuleSource')}
              </div>
              <div className="text-foreground">{module.source_name}</div>
              <div className="break-all font-mono text-[11px] text-muted-foreground select-text">
                {module.source_reference}
              </div>
            </div>

            {tags.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <div className="text-[11.5px] font-medium text-muted-foreground">
                  {t('candidateModuleTags')}
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {tags.map((tag) => (
                    <Badge key={tag} variant="secondary" className="font-mono">
                      {tag}
                    </Badge>
                  ))}
                </div>
              </div>
            )}
          </div>

          <div className="flex flex-col gap-1.5 px-4 py-3.5 text-xs">
            <div className="text-[11.5px] font-medium text-muted-foreground">
              {t('candidateModulePermissions')}
            </div>
            {permissions.length > 0 ? (
              <ul className="m-0 flex list-disc flex-col gap-1 pl-4 leading-relaxed text-foreground/90 marker:text-muted-foreground">
                {permissions.map((perm) => {
                  const desc = describeModulePermission(t, perm);
                  return (
                    <li key={perm}>
                      <span className="font-mono text-[11.5px]">{perm}</span>
                      {desc !== perm && (
                        <span className="ml-1.5 text-muted-foreground">{desc}</span>
                      )}
                    </li>
                  );
                })}
              </ul>
            ) : (
              <div className="text-muted-foreground">{t('moduleNoPermissions')}</div>
            )}
          </div>

          {(canInstallOrUpdate || removable) && (
            <div
              data-testid="candidate-module-detail-actions"
              className="flex flex-wrap items-center justify-end gap-2 px-4 py-3"
            >
              {canInstallOrUpdate && (
                <Button
                  variant="cobalt"
                  size="sm"
                  data-testid={`candidate-module-install-${module.id}`}
                  disabled={busy || removing}
                  leadingIcon={busy ? <ProgressRing size={13} /> : undefined}
                  onClick={onInstall}
                >
                  {module.status === 'update_available'
                    ? t('candidateUpdateAction')
                    : t('candidateInstallAction')}
                </Button>
              )}
              {removable && (
                <Button
                  variant="destructive"
                  size="sm"
                  data-testid={`candidate-module-remove-${module.id}`}
                  disabled={busy || removing}
                  onClick={() => {
                    setPurgeData(false);
                    setRemoveOpen(true);
                  }}
                >
                  {t('moduleRemove')}
                </Button>
              )}
            </div>
          )}
        </GlassSection>

        <div className="flex flex-col items-center justify-start pt-4" />
      </m.section>

      <Dialog
        open={removeOpen}
        onOpenChange={(open) => {
          if (!open && removing) return;
          setRemoveOpen(open);
        }}
        dismissible={!removing}
        title={formatCjkSpacing(t('moduleRemoveTitle', { name: module.name }))}
        description={t('moduleRemoveBody')}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={removing}
              onClick={() => setRemoveOpen(false)}
            >
              {t('cancel')}
            </Button>
            <Button
              variant="destructive"
              disabled={removing}
              data-testid="candidate-module-remove-confirm-btn"
              leadingIcon={removing ? <ProgressRing size={14} /> : undefined}
              onClick={() => void handleConfirmRemove()}
            >
              {t('moduleRemove')}
            </Button>
          </>
        }
      >
        <div className="flex items-center justify-between gap-3 text-xs text-muted-foreground select-none">
          <span>{t('modulePurgeData')}</span>
          <Switch
            aria-label={t('modulePurgeData')}
            checked={purgeData}
            disabled={removing}
            onCheckedChange={setPurgeData}
          />
        </div>
      </Dialog>
    </>
  );
}
