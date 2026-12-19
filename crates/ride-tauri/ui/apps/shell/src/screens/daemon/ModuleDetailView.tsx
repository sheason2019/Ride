import { ArrowLeft, ChevronRight, GitBranch } from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import type { BundleView, PackageDependency } from '../../state/hostTypes';
import {
  Badge,
  Button,
  DRILL_DOWN_TRANSITION,
  IconButton,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
} from '@ride/ui';
import {
  BundleExpandedDetails,
  getBundleStatus,
} from '../../components/BundleManagement';
import {
  bundleApprovedPermissions,
  hasPendingApprovals,
  type BundleManagerState,
} from '../../modules/settings/useBundleManager';

const moduleDrillVariants = {
  initial: (dir: number) => ({ opacity: 0, x: dir >= 0 ? 16 : -16 }),
  animate: {
    opacity: 1,
    x: 0,
    transition: DRILL_DOWN_TRANSITION.enter,
  },
  exit: (dir: number) => ({
    opacity: 0,
    x: dir >= 0 ? -12 : 12,
    transition: DRILL_DOWN_TRANSITION.exit,
  }),
};

export function formatModuleShortName(id: string): string {
  const leaf = id.split('/').filter(Boolean).pop();
  return leaf || id;
}

export interface ResolvedDependencyNode {
  key: string;
  contract: string;
  targetId: string | null;
  bundle: BundleView | null;
  optional: boolean;
}

export function resolveDependencyTarget(
  dep: PackageDependency,
  allBundles: BundleView[],
): ResolvedDependencyNode {
  if ('interface' in dep) {
    const byInterface =
      allBundles.find((b) =>
        (b.provides ?? []).some((p) => {
          const atIdx = p.lastIndexOf('@');
          const iface = atIdx >= 0 ? p.slice(0, atIdx) : p;
          return iface === dep.interface;
        }),
      ) ?? null;
    const byDefault = dep.default_impl
      ? (allBundles.find((b) => b.id === dep.default_impl) ?? null)
      : null;
    const bundle = byInterface ?? byDefault;
    return {
      key: `iface:${dep.interface}@${dep.version}:${dep.default_impl ?? ''}`,
      contract: `${dep.interface}@${dep.version}`,
      targetId: bundle?.id ?? dep.default_impl ?? dep.interface,
      bundle,
      optional: Boolean(dep.optional),
    };
  }
  const bundle = allBundles.find((b) => b.id === dep.package) ?? null;
  return {
    key: `pkg:${dep.package}`,
    contract: dep.version ? `${dep.package}@${dep.version}` : dep.package,
    targetId: dep.package,
    bundle,
    optional: Boolean(dep.optional),
  };
}

export function findPendingDependencies(
  root: BundleView,
  allBundles: BundleView[],
): BundleView[] {
  const queue: BundleView[] = [root];
  const visited = new Set<string>([root.id]);
  const pending: BundleView[] = [];
  while (queue.length > 0) {
    const current = queue.shift()!;
    for (const dep of current.dependencies ?? []) {
      const node = resolveDependencyTarget(dep, allBundles);
      if (!node.bundle || visited.has(node.bundle.id)) continue;
      visited.add(node.bundle.id);
      if (hasPendingApprovals(node.bundle)) {
        pending.push(node.bundle);
      }
      queue.push(node.bundle);
    }
  }
  return pending;
}

function DependencyTreeList({
  dependencies,
  allBundles,
  incompatibleBundles,
  ancestors,
  onSelectModule,
}: {
  dependencies: PackageDependency[];
  allBundles: BundleView[];
  incompatibleBundles: Set<string>;
  ancestors: Set<string>;
  onSelectModule: (id: string) => void;
}) {
  const { t } = useTranslation();

  return (
    <div className="flex flex-col gap-1">
      {dependencies.map((dep) => {
        const node = resolveDependencyTarget(dep, allBundles);
        const childDeps = node.bundle?.dependencies ?? [];
        const isCycle = Boolean(node.bundle && ancestors.has(node.bundle.id));
        const nextAncestors = node.bundle
          ? new Set([...ancestors, node.bundle.id])
          : ancestors;
        const status = node.bundle
          ? getBundleStatus(t, node.bundle, incompatibleBundles.has(node.bundle.id))
          : null;

        return (
          <div key={node.key} className="flex flex-col gap-1">
            {node.bundle && status ? (
              <button
                type="button"
                data-testid={`module-dep-item-${node.bundle.id}`}
                onClick={() => onSelectModule(node.bundle!.id)}
                className="ride-pressable-row flex w-full min-w-0 items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-foreground/[0.04] cursor-pointer outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
              >
                <span
                  aria-hidden="true"
                  className={cn('size-1.5 shrink-0 rounded-full', status.dotClass)}
                />
                <span className="min-w-0 truncate text-[12.5px] font-medium text-foreground">
                  {formatModuleShortName(node.bundle.id)}
                </span>
                <span className="shrink-0 font-mono text-[11px] text-muted-foreground tabular-nums">
                  {node.bundle.version}
                </span>
                <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-muted-foreground/80">
                  {node.contract}
                </span>
                {hasPendingApprovals(node.bundle) && (
                  <Badge variant="warning" className="shrink-0">
                    {t('bundleApprovalNeeded')}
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
                  {node.optional ? t('bundleDepOptional') : t('bundleDepMissing')}
                </Badge>
              </div>
            )}

            {childDeps.length > 0 && (
              <div className="ml-2.5 border-l border-glass-lead-line-subtle pl-3">
                {isCycle ? (
                  <div className="px-2 py-1 text-[11px] text-muted-foreground">
                    {t('bundleDepCycle')}
                  </div>
                ) : (
                  <DependencyTreeList
                    dependencies={childDeps}
                    allBundles={allBundles}
                    incompatibleBundles={incompatibleBundles}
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
  bundle,
  allBundles,
  drillDirection,
  incompatibleBundles,
  canUpgrade,
  canRemove,
  actionBusy,
  manager,
  onBack,
  onSelectModule,
}: {
  bundle: BundleView;
  allBundles: BundleView[];
  drillDirection: number;
  incompatibleBundles: Set<string>;
  canUpgrade: boolean;
  canRemove: boolean;
  actionBusy: boolean;
  manager: BundleManagerState;
  onBack: () => void;
  onSelectModule: (id: string) => void;
}) {
  const { t } = useTranslation();
  const isBusy = manager.busyName === bundle.id || actionBusy;
  const isIncompatible = incompatibleBundles.has(bundle.id);
  const pendingApproval = hasPendingApprovals(bundle);
  const pendingDeps = findPendingDependencies(bundle, allBundles);
  const primaryIsRemove = !pendingApproval && isIncompatible && !bundle.enabled && canRemove;
  const showSecondaryRemove = canRemove && !primaryIsRemove;
  const status = getBundleStatus(t, bundle, isIncompatible);
  const dependencies = bundle.dependencies ?? [];
  const metaText = `${bundle.id} · ${bundle.version}`;
  const liveSource =
    bundle.source &&
    typeof bundle.source === 'object' &&
    'kind' in bundle.source &&
    (bundle.source as { kind?: string }).kind === 'live'
      ? (bundle.source as { kind: 'live'; url: string })
      : null;
  const isLive = bundle.module_kind === 'live' || liveSource !== null;
  const hasRollback = Boolean(
    bundle.source &&
      typeof bundle.source === 'object' &&
      'last_good_digest' in bundle.source &&
      (bundle.source as { last_good_digest?: string | null }).last_good_digest,
  );

  return (
    <m.section
      key={`module-${bundle.id}`}
      data-testid="module-detail-view"
      custom={drillDirection}
      variants={moduleDrillVariants}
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
              {formatModuleShortName(bundle.id)}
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
                onClick={() => manager.setApprovalBundle(pendingDeps[0])}
              >
                {t('bundleApprove')}
              </Button>
            )}
            {pendingApproval ? (
              <Button
                variant="cobalt"
                size="default"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => manager.setApprovalBundle(bundle)}
              >
                {t('bundleApprove')}
              </Button>
            ) : primaryIsRemove ? (
              <Button
                variant="destructive"
                size="default"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => manager.setRemoveTarget(bundle)}
              >
                {t('bundleRemove')}
              </Button>
            ) : (
              <Button
                variant={bundle.enabled ? 'tonal' : 'default'}
                size="default"
                data-testid="module-primary-action-btn"
                disabled={isBusy}
                onClick={() => void manager.handleToggle(bundle)}
              >
                {bundle.enabled ? t('bundleDisable') : t('bundleEnable')}
              </Button>
            )}
          </div>
        </header>
      </div>

      <section
        aria-label={formatModuleShortName(bundle.id)}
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
                {bundle.explicit === false ? t('bundleDependencyTag') : t('bundleExplicitTag')}
              </Badge>
              {isLive && (
                <Badge
                  variant="default"
                  data-testid="module-detail-live-badge"
                  className="px-1.5 py-0 text-[10px] tracking-wide uppercase"
                >
                  {t('bundleLiveTag')}
                </Badge>
              )}
            </div>

            {((canUpgrade && !isIncompatible) || hasRollback || showSecondaryRemove) && (
              <div className="flex min-w-0 flex-wrap items-center gap-1.5">
                {canUpgrade && !isIncompatible && (
                  <Button
                    variant="tonal"
                    size="sm"
                    disabled={isBusy}
                    className="text-muted-foreground"
                    onClick={() => void manager.handleUpgrade(bundle)}
                  >
                    {t('bundleUpgrade')}
                  </Button>
                )}
                {hasRollback && (
                  <Button
                    variant="tonal"
                    size="sm"
                    disabled={isBusy}
                    className="text-muted-foreground"
                    onClick={() => void manager.handleRollback(bundle)}
                  >
                    {t('bundleRollback')}
                  </Button>
                )}
                {showSecondaryRemove && (
                  <Button
                    variant="destructive"
                    size="sm"
                    data-testid="module-detail-remove-btn"
                    disabled={isBusy}
                    onClick={() => manager.setRemoveTarget(bundle)}
                  >
                    {t('bundleRemove')}
                  </Button>
                )}
              </div>
            )}
          </div>

          {liveSource && (
            <div
              data-testid="module-detail-live-source"
              className="flex flex-col gap-0.5 rounded-xl bg-glass-inset px-3 py-2 font-mono text-[11px] text-muted-foreground select-text"
            >
              <span className="truncate">
                {t('bundleLiveEndpoint')}: {liveSource.url}
              </span>
            </div>
          )}

          {bundle.last_error && (
            <div className="text-xs text-destructive select-text">{bundle.last_error}</div>
          )}
        </div>

        <div data-testid="module-deps-tree" className="flex flex-col gap-2.5 px-4 py-3.5 text-xs">
          <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-muted-foreground">
            <GitBranch size={13} aria-hidden="true" />
            <span>{t('bundleDependencies')}</span>
          </div>
          {dependencies.length > 0 ? (
            <DependencyTreeList
              dependencies={dependencies}
              allBundles={allBundles}
              incompatibleBundles={incompatibleBundles}
              ancestors={new Set([bundle.id])}
              onSelectModule={onSelectModule}
            />
          ) : (
            <div className="text-muted-foreground">{t('bundleNoDependencies')}</div>
          )}
        </div>

        <div className="bg-glass-inset px-4 py-3.5">
          <BundleExpandedDetails
            permissions={bundleApprovedPermissions(bundle)}
            provides={bundle.provides ?? []}
          />
        </div>
      </section>

      <div className="flex flex-col items-center justify-start pt-4" />
    </m.section>
  );
}
