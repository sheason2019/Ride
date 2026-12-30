import { ArrowLeft } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import type { ModuleView } from '../../state/hostTypes';
import {
  Badge,
  Button,
  DRILL_SLIDE_VARIANTS,
  GlassSection,
  IconButton,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ride/ui';
import {
  ModuleExpandedDetails,
  getModuleStatus,
} from '../../components/ModuleManagement';
import {
  moduleDefinedPermissions,
  moduleRequiredPermissions,
  isModuleUserDisabled,
  type ModuleManagerState,
} from '../../state/useModuleManager';

export function ModuleDetailView({
  module,
  allModules,
  drillDirection,
  incompatibleModules,
  canRemove,
  actionBusy,
  highlightPermission = null,
  manager,
  onSelectModule,
  onBack,
}: {
  module: ModuleView;
  allModules: ModuleView[];
  drillDirection: number;
  incompatibleModules: Set<string>;
  canRemove: boolean;
  actionBusy: boolean;
  highlightPermission?: string | null;
  manager: ModuleManagerState;
  onSelectModule?: (id: string, permission?: string) => void;
  onBack: () => void;
}) {
  const { t } = useTranslation();
  const isBusy = manager.busyName === module.id || actionBusy;
  const isIncompatible = incompatibleModules.has(module.id);
  const shellEntries = Object.entries(module.shells ?? {});
  const status = getModuleStatus(t, module, isIncompatible);
  const userDisabled = isModuleUserDisabled(module);
  const showToggle = !(isIncompatible && userDisabled && canRemove);
  const hasBottomActions = showToggle || canRemove;

  return (
    <m.section
      key={`module-${module.id}`}
      data-testid="module-detail-view"
      custom={drillDirection}
      variants={DRILL_SLIDE_VARIANTS}
      initial="initial"
      animate="animate"
      exit="exit"
      className="mx-auto grid w-full max-w-[620px] flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[1fr_auto_1fr] px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
    >
      <div className="flex min-w-0 flex-col justify-end gap-5 pb-6">
        <header
          data-testid="module-detail-header"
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
                  data-testid="module-detail-back-btn"
                  onClick={onBack}
                >
                  <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
                </IconButton>
              }
            />
            <TooltipContent side="top">{t('backLabel')}</TooltipContent>
          </Tooltip>

          <div className="min-w-0 flex-1">
            <h1 className="m-0 break-all font-mono text-[17px] leading-snug font-medium tracking-tight text-foreground select-text sm:text-[19px]">
              {module.id}
            </h1>
            <div
              data-testid="module-detail-meta"
              className="mt-0.5 font-mono text-[12px] text-muted-foreground tabular-nums select-text"
            >
              {module.protocol ? `${module.version} · protocol ${module.protocol}` : module.version}
            </div>
          </div>
        </header>
      </div>

      <GlassSection
        variant="card"
        aria-label={module.id}
        data-testid="module-detail-card"
      >
        <div className="flex min-w-0 flex-col gap-3 px-4 py-3.5">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <span
              className={cn(
                'inline-flex items-center gap-1.5 text-xs',
                status.hasError ? 'font-medium text-destructive' : 'text-foreground',
              )}
            >
              <span
                aria-hidden="true"
                className={cn('size-1.5 rounded-full', status.dotClass)}
              />
              <span>{status.label}</span>
            </span>
          </div>

          {shellEntries.length > 0 && (
            <div
              data-testid="module-detail-shells"
              className="flex flex-wrap items-center gap-1.5 text-xs"
            >
              <span className="text-[11.5px] text-muted-foreground">
                {t('moduleShellCompatLabel')}
              </span>
              {shellEntries.map(([shellId, req]) => (
                <Badge key={shellId} variant="secondary" className="font-mono tabular-nums">
                  {shellId} {req}
                </Badge>
              ))}
            </div>
          )}

          {module.last_error && (
            <div className="text-xs text-destructive select-text">{module.last_error}</div>
          )}
          {module.warnings && module.warnings.length > 0 && (
            <pre
              data-testid="module-detail-warnings"
              className="m-0 overflow-auto rounded-xl bg-glass-inset p-3 font-mono text-[11px] leading-relaxed whitespace-pre-wrap break-words text-amber-600 dark:text-amber-400 select-text"
            >
              {module.warnings.join('\n')}
            </pre>
          )}
        </div>

        <div className="px-4 py-3.5">
          <ModuleExpandedDetails
            moduleId={module.id}
            allModules={allModules}
            requiredPermissions={moduleRequiredPermissions(module)}
            definedPermissions={moduleDefinedPermissions(module)}
            busy={isBusy}
            highlightPermission={highlightPermission}
            onInspectModule={onSelectModule}
            onSetGrant={(perm, decision) =>
              void manager.handleSetPermissionGrant(module.id, perm, decision)
            }
          />
        </div>

        {hasBottomActions && (
          <div
            data-testid="module-detail-actions"
            className="flex flex-wrap items-center justify-end gap-2 px-4 py-3"
          >
            {showToggle && (
              <Button
                variant={userDisabled ? 'cobalt' : 'tonal'}
                size="sm"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => void manager.handleToggle(module)}
              >
                {userDisabled ? t('moduleEnable') : t('moduleDisable')}
              </Button>
            )}
            {canRemove && (
              <Button
                variant="destructive"
                size="sm"
                data-testid="module-detail-remove-btn"
                disabled={isBusy}
                onClick={() => manager.setRemoveTarget(module)}
              >
                {t('moduleRemove')}
              </Button>
            )}
          </div>
        )}
      </GlassSection>

      <div className="flex flex-col items-center justify-start pt-4" />
    </m.section>
  );
}
