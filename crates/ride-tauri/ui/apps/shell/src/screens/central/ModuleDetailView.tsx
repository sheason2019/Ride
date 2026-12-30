import { ArrowLeft, GitBranch } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import type {
  ModuleView,
  PackageDependency,
} from '../../state/hostTypes';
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
  hasPendingApprovals,
  isModuleUserDisabled,
  type ModuleManagerState,
} from '../../state/useModuleManager';

export interface ResolvedDependencyNode {
  key: string;
  versionReq: string | null;
  targetId: string;
  module: ModuleView | null;
  optional: boolean;
}

export function resolveDependencyTarget(
  dep: PackageDependency,
  allModules: ModuleView[],
): ResolvedDependencyNode {
  const module = allModules.find((b) => b.id === dep.package) ?? null;
  return {
    key: `pkg:${dep.package}`,
    versionReq: dep.version?.trim() || null,
    targetId: dep.package,
    module,
    optional: Boolean(dep.optional),
  };
}

export function findPendingDependencies(
  root: ModuleView,
  allModules: ModuleView[],
): ModuleView[] {
  const queue: ModuleView[] = [root];
  const visited = new Set<string>([root.id]);
  const pending: ModuleView[] = [];
  while (queue.length > 0) {
    const current = queue.shift()!;
    for (const dep of current.dependencies ?? []) {
      const node = resolveDependencyTarget(dep, allModules);
      if (!node.module || visited.has(node.module.id)) continue;
      visited.add(node.module.id);
      if (hasPendingApprovals(node.module)) {
        pending.push(node.module);
      }
      queue.push(node.module);
    }
  }
  return pending;
}

function collectFlatDependencies(
  root: ModuleView,
  allModules: ModuleView[],
): ResolvedDependencyNode[] {
  const queue: PackageDependency[][] = [root.dependencies ?? []];
  const seenModules = new Set<string>([root.id]);
  const seenMissing = new Set<string>();
  const entries: ResolvedDependencyNode[] = [];

  while (queue.length > 0) {
    const deps = queue.shift()!;
    for (const dep of deps) {
      const node = resolveDependencyTarget(dep, allModules);
      if (node.module) {
        if (seenModules.has(node.module.id)) continue;
        seenModules.add(node.module.id);
        entries.push(node);
        if ((node.module.dependencies?.length ?? 0) > 0) {
          queue.push(node.module.dependencies!);
        }
      } else {
        const missingKey = node.targetId ?? node.key;
        if (seenModules.has(missingKey) || seenMissing.has(missingKey)) continue;
        seenMissing.add(missingKey);
        entries.push(node);
      }
    }
  }
  return entries;
}

function DependencyFlatList({
  entries,
  incompatibleModules,
  onApproveModule,
}: {
  entries: ResolvedDependencyNode[];
  incompatibleModules: Set<string>;
  onApproveModule: (module: ModuleView) => void;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex flex-col gap-1">
      {entries.map((node) => {
        const status = node.module
          ? getModuleStatus(t, node.module, incompatibleModules.has(node.module.id))
          : null;

        if (node.module && status) {
          const mod = node.module;
          const isPending = hasPendingApprovals(mod);
          const hasWarnings = (mod.warnings?.length ?? 0) > 0;
          const isAbnormal = isPending || hasWarnings || !mod.enabled || status.hasError;
          return (
            <div
              key={mod.id}
              data-testid={`module-dep-item-${mod.id}`}
              className="flex w-full min-w-0 items-center gap-2.5 py-1.5 text-left"
            >
              {isAbnormal && (
                <span
                  aria-hidden="true"
                  className={cn('size-1.5 shrink-0 rounded-full', status.dotClass)}
                />
              )}
              <div className="min-w-0 flex-1">
                <div className="break-all font-mono text-[12.5px] leading-snug font-medium text-foreground">
                  {mod.id}
                </div>
                <div className="mt-0.5 font-mono text-[11px] text-muted-foreground tabular-nums">
                  {mod.version}
                </div>
                {mod.last_error && (
                  <div className="mt-1 text-[11px] text-destructive select-text">
                    {mod.last_error}
                  </div>
                )}
                {mod.warnings && mod.warnings.length > 0 && (
                  <div className="mt-1 font-mono text-[11px] text-amber-600 dark:text-amber-400 select-text">
                    {mod.warnings.join('\n')}
                  </div>
                )}
              </div>
              {isPending ? (
                <Button
                  variant="cobalt"
                  size="xs"
                  data-testid={`module-dep-approve-${mod.id}`}
                  onClick={() => onApproveModule(mod)}
                >
                  {t('moduleApprove')}
                </Button>
              ) : isAbnormal ? (
                <Badge variant={status.badgeVariant} className="shrink-0">
                  {status.label}
                </Badge>
              ) : null}
            </div>
          );
        }

        return (
          <div
            key={node.key}
            data-testid={`module-dep-missing-${node.targetId}`}
            className="flex min-w-0 items-center gap-2.5 py-1.5 text-left"
          >
            <span
              aria-hidden="true"
              className="size-1.5 shrink-0 rounded-full bg-slate-400/70 dark:bg-slate-500/70"
            />
            <div className="min-w-0 flex-1">
              <div className="break-all font-mono text-[12.5px] leading-snug text-muted-foreground">
                {node.targetId}
              </div>
              {node.versionReq && (
                <div className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground/70">
                  {node.versionReq}
                </div>
              )}
            </div>
            <Badge variant={node.optional ? 'secondary' : 'warning'} className="shrink-0">
              {node.optional ? t('moduleDepOptional') : t('moduleDepMissing')}
            </Badge>
          </div>
        );
      })}
    </div>
  );
}

export function ModuleDetailView({
  module,
  allModules,
  drillDirection,
  incompatibleModules,
  canRemove,
  actionBusy,
  manager,
  onBack,
}: {
  module: ModuleView;
  allModules: ModuleView[];
  drillDirection: number;
  incompatibleModules: Set<string>;
  canRemove: boolean;
  actionBusy: boolean;
  manager: ModuleManagerState;
  onBack: () => void;
}) {
  const { t } = useTranslation();
  const isBusy = manager.busyName === module.id || actionBusy;
  const isIncompatible = incompatibleModules.has(module.id);
  const pendingApproval = hasPendingApprovals(module);
  const pendingDeps = findPendingDependencies(module, allModules);
  const shellEntries = Object.entries(module.shells ?? {});
  const status = getModuleStatus(t, module, isIncompatible);
  const flatDependencies = collectFlatDependencies(module, allModules);
  const hasRollback = Boolean(
    module.source &&
      typeof module.source === 'object' &&
      'last_good_digest' in module.source &&
      (module.source as { last_good_digest?: string | null }).last_good_digest,
  );
  const userDisabled = isModuleUserDisabled(module);
  const showToggle = !pendingApproval && !(isIncompatible && userDisabled && canRemove);
  const hasBottomActions =
    pendingApproval || pendingDeps.length > 0 || showToggle || hasRollback || canRemove;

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
            {module.explicit === false && (
              <Badge variant="secondary">{t('moduleDependencyTag')}</Badge>
            )}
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

        <div data-testid="module-deps-tree" className="flex flex-col gap-2.5 px-4 py-3.5 text-xs">
          <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-muted-foreground">
            <GitBranch size={13} aria-hidden="true" />
            <span>{t('moduleDependencies')}</span>
            {flatDependencies.length > 0 && (
              <span className="font-mono tabular-nums">{flatDependencies.length}</span>
            )}
          </div>
          {flatDependencies.length > 0 ? (
            <DependencyFlatList
              entries={flatDependencies}
              incompatibleModules={incompatibleModules}
              onApproveModule={(depMod) => manager.setApprovalModule(depMod)}
            />
          ) : (
            <div className="text-muted-foreground">{t('moduleNoDependencies')}</div>
          )}
        </div>

        <div className="px-4 py-3.5">
          <ModuleExpandedDetails
            requiredPermissions={moduleRequiredPermissions(module)}
            definedPermissions={moduleDefinedPermissions(module)}
            busy={isBusy}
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
            {!pendingApproval && pendingDeps.length > 0 && (
              <Button
                variant="cobalt"
                size="sm"
                data-testid="module-approve-dep-btn"
                disabled={isBusy}
                onClick={() => manager.setApprovalModule(pendingDeps[0])}
              >
                {t('moduleApprove')}
              </Button>
            )}
            {pendingApproval && (
              <Button
                variant="cobalt"
                size="sm"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => manager.setApprovalModule(module)}
              >
                {t('moduleApprove')}
              </Button>
            )}
            {hasRollback && (
              <Button
                variant="tonal"
                size="sm"
                disabled={isBusy}
                className="text-muted-foreground"
                onClick={() => void manager.handleRollback(module)}
              >
                {t('moduleRollback')}
              </Button>
            )}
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
