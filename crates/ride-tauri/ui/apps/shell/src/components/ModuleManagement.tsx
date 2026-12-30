import {
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from 'react';
import { ChevronRight } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
  GlassSection,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import type {
  DefaultPermission,
  ModuleView,
  PermissionDecision,
  PermissionDefinitionView,
  PermissionGrantView,
} from '../state/hostTypes';
import { describeModulePermission, shortModuleName } from '../state/useModuleManager';
import {
  PermissionGrantDialog,
  PermissionProviderBadge,
  permissionDecisionLabel,
  resolveEffectiveDecision,
  type ProviderLinkInfo,
} from './PermissionGrantDialog';

export function getModuleStatus(
  t: (k: string) => string,
  module: ModuleView,
  isIncompatible = false,
) {
  const hasError = Boolean(module.last_error);
  const hasWarning = isIncompatible;
  const dotClass = hasWarning
    ? 'bg-amber-500'
    : hasError
      ? 'bg-destructive'
      : module.enabled
        ? 'bg-emerald-500'
        : 'bg-slate-400 dark:bg-slate-500';
  const badgeVariant = hasWarning
    ? ('warning' as const)
    : hasError
      ? ('destructive' as const)
      : module.enabled
        ? ('success' as const)
        : ('secondary' as const);
  const label = isIncompatible
    ? t('moduleIncompatible')
    : hasError
      ? t('moduleError')
      : module.enabled
        ? t('moduleRunning')
        : t('moduleDisabled');
  return { dotClass, badgeVariant, label, hasError };
}

function channelPatternMatches(pattern: string, channel: string): boolean {
  const patSegs = pattern.split('/');
  const chSegs = channel.split('/');

  function match(pi: number, ci: number): boolean {
    while (pi < patSegs.length) {
      const seg = patSegs[pi];
      if (seg === '**') {
        if (pi === patSegs.length - 1) return true;
        for (let nextCi = ci; nextCi <= chSegs.length; nextCi++) {
          if (match(pi + 1, nextCi)) return true;
        }
        return false;
      }
      if (ci >= chSegs.length) return false;
      if (seg !== '*' && seg !== chSegs[ci]) return false;
      pi++;
      ci++;
    }
    return ci === chSegs.length;
  }

  return match(0, 0);
}

function patternSpecificityScore(pattern: string): [number, number, number] {
  let hasSingle = false;
  let hasDouble = false;
  let literals = 0;
  for (const seg of pattern.split('/')) {
    if (seg === '**') hasDouble = true;
    else if (seg === '*') hasSingle = true;
    else literals++;
  }
  const tier = hasDouble ? 2 : hasSingle ? 1 : 0;
  return [tier, -literals, -pattern.length];
}

function isMoreSpecificPattern(a: string, b: string): boolean {
  const sa = patternSpecificityScore(a);
  const sb = patternSpecificityScore(b);
  for (let i = 0; i < 3; i++) {
    if (sa[i] !== sb[i]) return sa[i] < sb[i];
  }
  return false;
}

function findMatchingDefinition(
  channel: string,
  defs: readonly PermissionDefinitionView[],
): PermissionDefinitionView | null {
  let best: PermissionDefinitionView | null = null;
  for (const def of defs) {
    if (!channelPatternMatches(def.id, channel)) continue;
    if (!best || isMoreSpecificPattern(def.id, best.id)) {
      best = def;
    }
  }
  return best;
}

function defaultPolicyLabel(
  t: (k: string) => string,
  policy: DefaultPermission,
): string {
  if (policy === 'allow') return t('modulePermissionDefaultAllow');
  if (policy === 'approve') return t('modulePermissionDefaultApprove');
  return t('modulePermissionDefaultReject');
}

interface PermissionConsumerEntry {
  module: ModuleView;
  grant: PermissionGrantView;
}

function resolveProviderLink(
  grant: PermissionGrantView,
  currentModuleId: string,
  modulesById: Map<string, ModuleView>,
  canInspect: boolean,
): ProviderLinkInfo | null {
  const raw = grant.provider?.trim();
  if (!raw) return null;
  if (raw === 'host/kernel') {
    return {
      fullId: raw,
      shortName: raw,
      isSystem: true,
      interactive: false,
      targetPermission: grant.permission,
    };
  }
  const providerMod = modulesById.get(raw);
  const matchedDef = providerMod
    ? findMatchingDefinition(grant.permission, providerMod.defined_permissions ?? [])
    : null;
  return {
    fullId: raw,
    shortName: shortModuleName(raw),
    isSystem: false,
    interactive: Boolean(canInspect && providerMod && raw !== currentModuleId),
    targetPermission: matchedDef?.id ?? grant.permission,
  };
}

function PermissionRow({
  grant,
  providerLink,
  idPrefix,
  busy,
  isTarget,
  targetRowRef,
  onOpenDialog,
  onInspectModule,
}: {
  grant: PermissionGrantView;
  providerLink: ProviderLinkInfo | null;
  idPrefix: string;
  busy: boolean;
  isTarget: boolean;
  targetRowRef?: RefObject<HTMLLIElement | null>;
  onOpenDialog?: () => void;
  onInspectModule?: (moduleId: string, permission?: string) => void;
}) {
  const { t } = useTranslation();
  const summary = formatCjkSpacing(describeModulePermission(t, grant.permission, grant.description));
  const hasHumanTitle = summary !== grant.permission;
  const trimmedReason = grant.reason?.trim() ?? '';
  const distinctReason =
    trimmedReason.length > 0 &&
    trimmedReason !== summary &&
    trimmedReason !== (grant.description?.trim() ?? '')
      ? formatCjkSpacing(trimmedReason)
      : null;

  const effectiveDecision = resolveEffectiveDecision(grant);

  const safeKey = grant.permission.replace(/[^a-zA-Z0-9_-]/g, '_');
  const labelId = `${idPrefix}-label-${safeKey}`;
  const valueId = `${idPrefix}-value-${safeKey}`;
  const descId = distinctReason ? `${idPrefix}-desc-${safeKey}` : undefined;

  const showMetaRow = hasHumanTitle || Boolean(providerLink);

  return (
    <li
      ref={isTarget ? targetRowRef : undefined}
      data-testid={`module-permission-row-${grant.permission}`}
      className={cn(
        'relative flex min-h-[52px] items-center justify-between gap-3 px-3.5 py-2.5 transition-colors',
        onOpenDialog && 'ride-pressable-row select-none',
      )}
    >
      <div className="min-w-0 flex-1">
        {hasHumanTitle ? (
          <div
            id={labelId}
            className="text-[13px] leading-snug font-medium text-foreground text-pretty"
          >
            {summary}
          </div>
        ) : (
          <div
            id={labelId}
            className="break-all font-mono text-[12.5px] leading-snug font-medium text-foreground"
          >
            {grant.permission}
          </div>
        )}

        {distinctReason && (
          <p
            id={descId}
            className="m-0 mt-0.5 text-[12px] leading-relaxed text-muted-foreground text-pretty"
          >
            {distinctReason}
          </p>
        )}

        {showMetaRow && (
          <div className="mt-1 flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[11px] text-muted-foreground/80">
            {hasHumanTitle && (
              <code className="break-all font-mono text-[11px] text-muted-foreground/80">
                {grant.permission}
              </code>
            )}
            {providerLink && (
              <>
                {hasHumanTitle && <span aria-hidden="true">·</span>}
                <PermissionProviderBadge
                  providerLink={providerLink}
                  permission={grant.permission}
                  testId="module-perm-provider-link"
                  ariaLabel={t('modulePermissionInspectProvider', {
                    name: providerLink.shortName,
                    permission: grant.permission,
                  })}
                  className="relative z-10 inline-flex cursor-pointer items-center gap-0.5 rounded-md px-1.5 py-0.5 -my-0.5 text-[11px] text-muted-foreground transition-colors outline-none hover:bg-primary/10 hover:text-primary focus-visible:ring-2 focus-visible:ring-ring [@media(pointer:coarse)]:min-h-8"
                  onInspect={onInspectModule}
                />
              </>
            )}
          </div>
        )}
      </div>

      {onOpenDialog && (
        <button
          type="button"
          disabled={busy}
          aria-haspopup="dialog"
          aria-labelledby={`${labelId} ${valueId}`}
          aria-describedby={descId}
          data-testid={`module-perm-${grant.permission}-trigger`}
          data-decision={effectiveDecision}
          onClick={onOpenDialog}
          className="inline-flex shrink-0 cursor-pointer items-center gap-1 text-[12.5px] leading-none whitespace-nowrap text-muted-foreground outline-none after:absolute after:inset-0 after:content-[''] focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
        >
          <span id={valueId}>{permissionDecisionLabel(t, effectiveDecision)}</span>
          <ChevronRight
            size={14}
            strokeWidth={1.8}
            aria-hidden="true"
            className="shrink-0 text-muted-foreground/55"
          />
        </button>
      )}
    </li>
  );
}

function DefinedPermissionRow({
  def,
  consumers,
  idPrefix,
  isTarget,
  targetRowRef,
  onInspectModule,
}: {
  def: PermissionDefinitionView;
  consumers: readonly PermissionConsumerEntry[];
  idPrefix: string;
  isTarget: boolean;
  targetRowRef?: RefObject<HTMLLIElement | null>;
  onInspectModule?: (moduleId: string, permission?: string) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(isTarget);
  const trimmedDesc = def.description?.trim() ?? '';
  const summary = trimmedDesc ? formatCjkSpacing(trimmedDesc) : def.id;
  const hasHumanTitle = trimmedDesc.length > 0;
  const safeDefKey = def.id.replace(/[^a-zA-Z0-9_-]/g, '_');
  const defLabelId = `${idPrefix}-def-${safeDefKey}`;

  useEffect(() => {
    if (isTarget) {
      setOpen(true);
    }
  }, [isTarget]);

  const headerText = (
    <div className="min-w-0 flex-1">
      {hasHumanTitle ? (
        <div
          id={defLabelId}
          className="text-[13px] leading-snug font-medium text-foreground text-pretty"
        >
          {summary}
        </div>
      ) : (
        <div
          id={defLabelId}
          className="break-all font-mono text-[12.5px] leading-snug font-medium text-foreground select-text"
        >
          {def.id}
        </div>
      )}

      <div className="mt-1 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-[11px] text-muted-foreground/80">
        {hasHumanTitle && (
          <>
            <code className="break-all font-mono text-[11px] text-muted-foreground/80 select-text">
              {def.id}
            </code>
            <span aria-hidden="true">·</span>
          </>
        )}
        <span>{defaultPolicyLabel(t, def.default_permission)}</span>
      </div>
    </div>
  );

  if (consumers.length === 0) {
    return (
      <li
        ref={isTarget ? targetRowRef : undefined}
        data-testid={`module-defined-permission-row-${def.id}`}
        className="relative flex min-h-[52px] items-center justify-between gap-3 px-3.5 py-2.5 transition-colors"
      >
        {headerText}
        <span className="shrink-0 text-[12.5px] leading-none whitespace-nowrap text-muted-foreground/70 tabular-nums">
          {formatCjkSpacing(t('moduleDefinedPermissionCallerCount', { count: 0 }))}
        </span>
      </li>
    );
  }

  return (
    <li
      ref={isTarget ? targetRowRef : undefined}
      data-testid={`module-defined-permission-row-${def.id}`}
      className="relative transition-colors"
    >
      <Collapsible open={open} onOpenChange={setOpen}>
        <CollapsibleTrigger
          data-testid={`module-defined-permission-trigger-${def.id}`}
          className="ride-pressable-row flex min-h-[52px] w-full cursor-pointer items-center justify-between gap-3 px-3.5 py-2.5 text-left outline-none select-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          {headerText}
          <div className="flex shrink-0 items-center gap-1 text-[12.5px] leading-none whitespace-nowrap text-muted-foreground tabular-nums">
            <span>
              {formatCjkSpacing(
                t('moduleDefinedPermissionCallerCount', { count: consumers.length }),
              )}
            </span>
            <ChevronRight
              size={14}
              strokeWidth={1.8}
              aria-hidden="true"
              className={cn(
                'shrink-0 text-muted-foreground/55 transition-transform duration-200 ease-[var(--ease-out-quint)] motion-reduce:transition-none',
                open && 'rotate-90 text-muted-foreground',
              )}
            />
          </div>
        </CollapsibleTrigger>

        <CollapsibleContent data-testid={`module-defined-permission-panel-${def.id}`}>
          <div className="px-3 pt-0.5 pb-3">
            <ul
              role="list"
              className="m-0 flex list-none flex-col divide-y divide-glass-lead-line-subtle overflow-hidden rounded-lg bg-muted p-0"
            >
              {consumers.map(({ module: caller, grant }) => {
                const shortName = shortModuleName(caller.id);
                const effectiveDecision = resolveEffectiveDecision(grant);
                const showPreApproved = Boolean(
                  grant.in_allow_list && !grant.decision && def.default_permission !== 'allow',
                );
                const rowBody = (
                  <>
                    <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-0.5">
                      <span
                        title={caller.id}
                        className="truncate font-mono text-[12px] text-foreground"
                      >
                        {shortName}
                      </span>
                      {showPreApproved && (
                        <span className="text-[11px] text-muted-foreground/75">
                          {t('modulePermissionPreApproved')}
                        </span>
                      )}
                      {!caller.enabled && (
                        <span className="text-[11px] text-muted-foreground/70">
                          {t('moduleDisabled')}
                        </span>
                      )}
                    </div>

                    <div className="flex shrink-0 items-center gap-1 text-[12.5px] leading-none whitespace-nowrap text-muted-foreground">
                      <span>{permissionDecisionLabel(t, effectiveDecision)}</span>
                      {onInspectModule && (
                        <ChevronRight
                          size={14}
                          strokeWidth={1.8}
                          aria-hidden="true"
                          className="shrink-0 text-muted-foreground/55"
                        />
                      )}
                    </div>
                  </>
                );

                return (
                  <li key={`${caller.id}:${grant.permission}`}>
                    {onInspectModule ? (
                      <button
                        type="button"
                        aria-label={t('modulePermissionInspectCaller', {
                          name: shortName,
                          permission: grant.permission,
                        })}
                        data-testid={`module-defined-caller-link-${def.id}-${caller.id}`}
                        data-decision={effectiveDecision}
                        onClick={() => onInspectModule(caller.id, grant.permission)}
                        className="ride-pressable-row flex min-h-11 w-full cursor-pointer items-center justify-between gap-3 px-3 py-2 text-left outline-none select-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
                      >
                        {rowBody}
                      </button>
                    ) : (
                      <div
                        data-testid={`module-defined-caller-link-${def.id}-${caller.id}`}
                        data-decision={effectiveDecision}
                        className="flex min-h-11 w-full items-center justify-between gap-3 px-3 py-2 text-left"
                      >
                        {rowBody}
                      </div>
                    )}
                  </li>
                );
              })}
            </ul>
          </div>
        </CollapsibleContent>
      </Collapsible>
    </li>
  );
}

export function ModuleExpandedDetails({
  moduleId,
  allModules = [],
  requiredPermissions,
  definedPermissions = [],
  busy = false,
  highlightPermission = null,
  onSetGrant,
  onInspectModule,
  showEmptyPermissions = true,
  className,
}: {
  moduleId: string;
  allModules?: ModuleView[];
  requiredPermissions: PermissionGrantView[];
  definedPermissions?: PermissionDefinitionView[];
  busy?: boolean;
  highlightPermission?: string | null;
  onSetGrant?: (permission: string, decision: PermissionDecision) => void;
  onInspectModule?: (moduleId: string, permission?: string) => void;
  showEmptyPermissions?: boolean;
  className?: string;
}) {
  const { t } = useTranslation();
  const idPrefix = useId();
  const highlightedRowRef = useRef<HTMLLIElement | null>(null);
  const [editingPermission, setEditingPermission] = useState<string | null>(null);

  useEffect(() => {
    setEditingPermission(null);
  }, [moduleId]);

  const editingGrant = useMemo(
    () =>
      editingPermission
        ? (requiredPermissions.find((g) => g.permission === editingPermission) ?? null)
        : null,
    [editingPermission, requiredPermissions],
  );

  const modulesById = useMemo(() => {
    const map = new Map<string, ModuleView>();
    for (const mod of allModules) {
      map.set(mod.id, mod);
    }
    return map;
  }, [allModules]);

  const consumersByDefId = useMemo(() => {
    const map = new Map<string, PermissionConsumerEntry[]>();
    if (definedPermissions.length === 0 || allModules.length === 0) return map;
    for (const other of allModules) {
      if (other.id === moduleId) continue;
      for (const grant of other.required_permissions ?? []) {
        if (grant.provider !== moduleId) continue;
        const matched = findMatchingDefinition(grant.permission, definedPermissions);
        if (!matched) continue;
        let list = map.get(matched.id);
        if (!list) {
          list = [];
          map.set(matched.id, list);
        }
        list.push({ module: other, grant });
      }
    }
    for (const list of map.values()) {
      list.sort(
        (a, b) =>
          shortModuleName(a.module.id).localeCompare(shortModuleName(b.module.id)) ||
          a.module.id.localeCompare(b.module.id),
      );
    }
    return map;
  }, [allModules, definedPermissions, moduleId]);

  const highlightMatchesRequired = Boolean(
    highlightPermission && requiredPermissions.some((g) => g.permission === highlightPermission),
  );
  const highlightedDefinedId = useMemo(() => {
    if (!highlightPermission || highlightMatchesRequired || definedPermissions.length === 0) {
      return null;
    }
    const exact = definedPermissions.find((d) => d.id === highlightPermission);
    if (exact) return exact.id;
    return findMatchingDefinition(highlightPermission, definedPermissions)?.id ?? null;
  }, [definedPermissions, highlightMatchesRequired, highlightPermission]);

  useEffect(() => {
    if (!highlightPermission) return;
    const el = highlightedRowRef.current;
    if (el && typeof el.scrollIntoView === 'function') {
      const prefersReduced =
        typeof window !== 'undefined' &&
        typeof window.matchMedia === 'function' &&
        window.matchMedia('(prefers-reduced-motion: reduce)').matches;
      el.scrollIntoView({
        behavior: prefersReduced ? 'auto' : 'smooth',
        block: 'center',
      });
    }
  }, [highlightPermission, moduleId]);

  const hasAny =
    requiredPermissions.length > 0 || definedPermissions.length > 0 || showEmptyPermissions;
  if (!hasAny) return null;

  const orderedDefs = [
    ...definedPermissions.filter((def) => (consumersByDefId.get(def.id)?.length ?? 0) > 0),
    ...definedPermissions.filter((def) => (consumersByDefId.get(def.id)?.length ?? 0) === 0),
  ];

  const renderGrantList = (grants: readonly PermissionGrantView[], testId: string) => (
    <GlassSection variant="inset">
      <ul
        role="list"
        data-testid={testId}
        className="m-0 list-none divide-y divide-glass-lead-line-subtle p-0"
      >
        {grants.map((grant) => (
          <PermissionRow
            key={grant.permission}
            grant={grant}
            providerLink={resolveProviderLink(
              grant,
              moduleId,
              modulesById,
              Boolean(onInspectModule),
            )}
            idPrefix={idPrefix}
            busy={busy}
            isTarget={Boolean(highlightPermission && grant.permission === highlightPermission)}
            targetRowRef={highlightedRowRef}
            onOpenDialog={onSetGrant ? () => setEditingPermission(grant.permission) : undefined}
            onInspectModule={onInspectModule}
          />
        ))}
      </ul>
    </GlassSection>
  );

  const renderDefinedList = (defs: readonly PermissionDefinitionView[], testId: string) => (
    <GlassSection variant="inset">
      <ul
        role="list"
        data-testid={testId}
        className="m-0 list-none divide-y divide-glass-lead-line-subtle p-0"
      >
        {defs.map((def) => (
          <DefinedPermissionRow
            key={def.id}
            def={def}
            consumers={consumersByDefId.get(def.id) ?? []}
            idPrefix={idPrefix}
            isTarget={highlightedDefinedId === def.id}
            targetRowRef={highlightedRowRef}
            onInspectModule={onInspectModule}
          />
        ))}
      </ul>
    </GlassSection>
  );

  return (
    <div className={cn('@container flex flex-col gap-5 text-xs', className)}>
      <div className="flex flex-col gap-2">
        <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-muted-foreground">
          <span>{t('modulePermissions')}</span>
          {requiredPermissions.length > 0 && (
            <span className="font-mono tabular-nums">{requiredPermissions.length}</span>
          )}
        </div>

        {requiredPermissions.length > 0 ? (
          renderGrantList(requiredPermissions, 'module-permissions-list')
        ) : (
          <div className="text-muted-foreground">{t('moduleNoPermissions')}</div>
        )}
      </div>

      {definedPermissions.length > 0 && (
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-muted-foreground">
            <span>{t('moduleDefinedPermissions')}</span>
            <span className="font-mono tabular-nums">{definedPermissions.length}</span>
          </div>
          {renderDefinedList(orderedDefs, 'module-defined-permissions-list')}
        </div>
      )}

      {onSetGrant && (
        <PermissionGrantDialog
          grant={editingGrant}
          providerLink={
            editingGrant
              ? resolveProviderLink(
                  editingGrant,
                  moduleId,
                  modulesById,
                  Boolean(onInspectModule),
                )
              : null
          }
          busy={busy}
          onClose={() => setEditingPermission(null)}
          onSelect={onSetGrant}
          onInspectModule={onInspectModule}
        />
      )}
    </div>
  );
}
