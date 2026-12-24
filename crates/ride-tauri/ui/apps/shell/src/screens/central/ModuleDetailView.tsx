import { ArrowLeft, ChevronRight, GitBranch } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import type { ModuleView, PackageDependency } from '../../state/hostTypes';
import {
  Badge,
  Button,
  DRILL_SLIDE_VARIANTS,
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
  moduleApprovedPermissions,
  hasPendingApprovals,
  type ModuleManagerState,
} from '../../state/useModuleManager';

export function formatModuleShortName(id: string): string {
  const leaf = id.split('/').filter(Boolean).pop();
  return leaf || id;
}

export interface ResolvedDependencyNode {
  key: string;
  contract: string;
  targetId: string | null;
  module: ModuleView | null;
  optional: boolean;
}

export function resolveDependencyTarget(
  dep: PackageDependency,
  allModules: ModuleView[],
): ResolvedDependencyNode {
  if ('interface' in dep) {
    const byInterface =
      allModules.find((b) =>
        (b.provides ?? []).some((p) => {
          const atIdx = p.lastIndexOf('@');
          const iface = atIdx >= 0 ? p.slice(0, atIdx) : p;
          return iface === dep.interface;
        }),
      ) ?? null;
    const byDefault = dep.default_impl
      ? (allModules.find((b) => b.id === dep.default_impl) ?? null)
      : null;
    const module = byInterface ?? byDefault;
    return {
      key: `iface:${dep.interface}@${dep.version}:${dep.default_impl ?? ''}`,
      contract: `${dep.interface}@${dep.version}`,
      targetId: module?.id ?? dep.default_impl ?? dep.interface,
      module,
      optional: Boolean(dep.optional),
    };
  }
  const module = allModules.find((b) => b.id === dep.package) ?? null;
  return {
    key: `pkg:${dep.package}`,
    contract: dep.version ? `${dep.package}@${dep.version}` : dep.package,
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

function DependencyTreeList({
  dependencies,
  allModules,
  incompatibleModules,
  ancestors,
  onSelectModule,
}: {
  dependencies: PackageDependency[];
  allModules: ModuleView[];
  incompatibleModules: Set<string>;
  ancestors: Set<string>;
  onSelectModule: (id: string) => void;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex flex-col gap-1">
      {dependencies.map((dep) => {
        const node = resolveDependencyTarget(dep, allModules);
        const childDeps = node.module?.dependencies ?? [];
        const isCycle = Boolean(node.module && ancestors.has(node.module.id));
        const nextAncestors = node.module
          ? new Set([...ancestors, node.module.id])
          : ancestors;
        const status = node.module
          ? getModuleStatus(t, node.module, incompatibleModules.has(node.module.id))
          : null;

        return (
          <div key={node.key} className="flex flex-col gap-1">
            {node.module && status ? (
              <button
                type="button"
                data-testid={`module-dep-item-${node.module.id}`}
                onClick={() => onSelectModule(node.module!.id)}
                className="ride-pressable-row flex w-full min-w-0 items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-foreground/[0.04] cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
              >
                <span
                  aria-hidden="true"
                  className={cn('size-1.5 shrink-0 rounded-full', status.dotClass)}
                />
                <span className="min-w-0 truncate text-[12.5px] font-medium text-foreground">
                  {formatModuleShortName(node.module.id)}
                </span>
                <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
                  {node.module.version}
                </span>
                <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground/80">
                  {node.contract}
                </span>
                {hasPendingApprovals(node.module) && (
                  <Badge variant="warning" className="shrink-0">
                    {t('moduleApprovalNeeded')}
                  </Badge>
                )}
                <ChevronRight size={13} className="shrink-0 text-muted-foreground/75" />
              </button>
            ) : (
              <div
                data-testid={`module-dep-missing-${node.targetId ?? node.key}`}
                className="flex min-w-0 items-center gap-2 rounded-lg px-2 py-1.5 text-left"
              >
                <span
                  aria-hidden="true"
                  className="size-1.5 shrink-0 rounded-full bg-slate-400/70 dark:bg-slate-500/70"
                />
                <span className="min-w-0 truncate text-[12.5px] text-muted-foreground">
                  {formatModuleShortName(node.targetId ?? node.contract)}
                </span>
                <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground/70">
                  {node.contract}
                </span>
                <Badge variant={node.optional ? 'secondary' : 'warning'} className="shrink-0">
                  {node.optional ? t('moduleDepOptional') : t('moduleDepMissing')}
                </Badge>
              </div>
            )}

            {childDeps.length > 0 && (
              <div className="ml-2.5 border-l border-glass-lead-line-subtle pl-3">
                {isCycle ? (
                  <div className="px-2 py-1 text-[11px] text-muted-foreground">
                    {t('moduleDepCycle')}
                  </div>
                ) : (
                  <DependencyTreeList
                    dependencies={childDeps}
                    allModules={allModules}
                    incompatibleModules={incompatibleModules}
                    ancestors={nextAncestors}
                    onSelectModule={onSelectModule}
                  />
                )}
              </div>
            )}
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
  onSelectModule,
}: {
  module: ModuleView;
  allModules: ModuleView[];
  drillDirection: number;
  incompatibleModules: Set<string>;
  canRemove: boolean;
  actionBusy: boolean;
  manager: ModuleManagerState;
  onBack: () => void;
  onSelectModule: (id: string) => void;
}) {
  const { t } = useTranslation();
  const isBusy = manager.busyName === module.id || actionBusy;
  const isIncompatible = incompatibleModules.has(module.id);
  const pendingApproval = hasPendingApprovals(module);
  const pendingDeps = findPendingDependencies(module, allModules);
  const primaryIsRemove = !pendingApproval && isIncompatible && !module.enabled && canRemove;
  const showSecondaryRemove = canRemove && !primaryIsRemove;
  const status = getModuleStatus(t, module, isIncompatible);
  const dependencies = module.dependencies ?? [];
  const metaText = `${module.id} · ${module.version}`;
  const hasRollback = Boolean(
    module.source &&
      typeof module.source === 'object' &&
      'last_good_digest' in module.source &&
      (module.source as { last_good_digest?: string | null }).last_good_digest,
  );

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
            <h1 className="m-0 truncate text-[22px] leading-snug font-medium tracking-tight text-foreground sm:text-[24px]">
              {formatModuleShortName(module.id)}
            </h1>
            <div
              data-testid="module-detail-meta"
              title={metaText}
              className="mt-0.5 truncate font-mono text-[12px] text-muted-foreground tabular-nums select-text"
            >
              {metaText}
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            {!pendingApproval && pendingDeps.length > 0 && (
              <Button
                variant="cobalt"
                size="default"
                data-testid="module-approve-dep-btn"
                disabled={isBusy}
                onClick={() => manager.setApprovalModule(pendingDeps[0])}
              >
                {t('moduleApprove')}
              </Button>
            )}
            {pendingApproval ? (
              <Button
                variant="cobalt"
                size="default"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => manager.setApprovalModule(module)}
              >
                {t('moduleApprove')}
              </Button>
            ) : primaryIsRemove ? (
              <Button
                variant="destructive"
                size="default"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => manager.setRemoveTarget(module)}
              >
                {t('moduleRemove')}
              </Button>
            ) : (
              <Button
                variant={module.enabled ? 'tonal' : 'default'}
                size="default"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => void manager.handleToggle(module)}
              >
                {module.enabled ? t('moduleDisable') : t('moduleEnable')}
              </Button>
            )}
          </div>
        </header>
      </div>

      <section
        aria-label={formatModuleShortName(module.id)}
        data-testid="module-detail-card"
        className="glass-pane-card min-w-0 divide-y divide-glass-lead-line-subtle overflow-hidden rounded-2xl"
      >
        <div className="flex min-w-0 flex-col gap-3 px-4 py-3.5">
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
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
              <Badge variant="secondary">
                {module.explicit === false ? t('moduleDependencyTag') : t('moduleExplicitTag')}
              </Badge>
            </div>

            {(hasRollback || showSecondaryRemove) && (
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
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
                {showSecondaryRemove && (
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
          </div>

          {module.last_error && (
            <div className="text-xs text-destructive select-text">{module.last_error}</div>
          )}
        </div>

        <div data-testid="module-deps-tree" className="flex flex-col gap-2.5 px-4 py-3.5 text-xs">
          <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-muted-foreground">
            <GitBranch size={13} aria-hidden="true" />
            <span>{t('moduleDependencies')}</span>
          </div>
          {dependencies.length > 0 ? (
            <DependencyTreeList
              dependencies={dependencies}
              allModules={allModules}
              incompatibleModules={incompatibleModules}
              ancestors={new Set([module.id])}
              onSelectModule={onSelectModule}
            />
          ) : (
            <div className="text-muted-foreground">{t('moduleNoDependencies')}</div>
          )}
        </div>

        <div className="bg-glass-inset px-4 py-3.5">
          <ModuleExpandedDetails
            permissions={moduleApprovedPermissions(module)}
            provides={module.provides ?? []}
          />
        </div>
      </section>

      <div className="flex flex-col items-center justify-start pt-4" />
    </m.section>
  );
}
