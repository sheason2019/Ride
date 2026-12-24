import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowLeft,
  Check,
  ChevronRight,
  Download,
  Plus,
  RefreshCw,
  ShieldAlert,
} from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Chip,
  DRILL_SLIDE_VARIANTS,
  Dialog,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  IconButton,
  ProgressRing,
  SPRING_DISCLOSURE,
  Switch,
  TextField,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
  formatCjkSpacing,
  useToast,
} from '@ride/ui';
import type { HostBridge } from '../../state/hostBridge';
import { asHostFailure } from '../../state/hostBridge';
import type {
  CandidateCatalogSnapshot,
  CandidateInstallStatus,
  CandidateModuleView,
  CandidateSourceView,
} from '../../state/hostTypes';
import { useBackHandler } from '../../state/backStack';

function isSelectable(status: CandidateInstallStatus): boolean {
  return status === 'not_installed' || status === 'update_available';
}

function moduleStatusMeta(
  t: (k: string) => string,
  mod: CandidateModuleView,
): { dotClass: string; label: string; versionRange?: string } {
  switch (mod.status) {
    case 'installed':
      return { dotClass: 'bg-emerald-500', label: t('candidateStatusInstalled') };
    case 'update_available':
      return {
        dotClass: 'bg-sky-500',
        label: t('candidateStatusUpdate'),
        versionRange: mod.installed_version
          ? `${mod.installed_version} -> ${mod.version}`
          : undefined,
      };
    case 'incompatible':
      return { dotClass: 'bg-amber-500', label: t('candidateStatusIncompatible') };
    case 'not_installed':
      return { dotClass: 'bg-slate-400 dark:bg-slate-500', label: t('candidateStatusNotInstalled') };
  }
}

export interface CandidatesViewProps {
  bridge: HostBridge;
  drillDirection: number;
  onBack: () => void;
  onRefreshModules: () => Promise<void>;
}

export function CandidatesView({
  bridge,
  drillDirection,
  onBack,
  onRefreshModules,
}: CandidatesViewProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();
  const [snapshot, setSnapshot] = useState<CandidateCatalogSnapshot>({
    sources: [],
    modules: [],
  });
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [busySource, setBusySource] = useState<string | null>(null);
  const [expandedSource, setExpandedSource] = useState<string | null>(null);

  const [subscribeOpen, setSubscribeOpen] = useState(false);
  const [subscribeInput, setSubscribeInput] = useState('');
  const [subscribeError, setSubscribeError] = useState('');
  const [subscribing, setSubscribing] = useState(false);
  const subscribeInputRef = useRef<HTMLInputElement | null>(null);

  const [query, setQuery] = useState('');
  const [selectedCategory, setSelectedCategory] = useState<string | null>(null);
  const [selectedRefs, setSelectedRefs] = useState<Set<string>>(() => new Set());
  const [itemErrors, setItemErrors] = useState<Record<string, string>>({});

  const applySnapshot = useCallback((data: CandidateCatalogSnapshot) => {
    setSnapshot(data);
    const selectableRefs = new Set(
      data.modules.filter((m) => isSelectable(m.status)).map((m) => m.reference),
    );
    setSelectedRefs((prev) => {
      if (prev.size === 0) return prev;
      let changed = false;
      const next = new Set<string>();
      for (const ref of prev) {
        if (selectableRefs.has(ref)) {
          next.add(ref);
        } else {
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, []);

  const loadSnapshot = useCallback(async () => {
    if (!bridge.candidateList) {
      setLoading(false);
      return;
    }
    try {
      const data = await bridge.candidateList();
      applySnapshot(data);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setLoading(false);
    }
  }, [applySnapshot, bridge, showToast]);

  useEffect(() => {
    void loadSnapshot();
  }, [loadSnapshot]);

  useEffect(() => {
    if (!subscribeOpen) return;
    const frame = requestAnimationFrame(() =>
      subscribeInputRef.current?.focus({ preventScroll: true }),
    );
    return () => cancelAnimationFrame(frame);
  }, [subscribeOpen]);

  useBackHandler(
    () => {
      if (!subscribing) setSubscribeOpen(false);
      return true;
    },
    subscribeOpen,
  );

  const categories = useMemo(() => {
    const set = new Set<string>();
    for (const mod of snapshot.modules) {
      if (mod.category) set.add(mod.category);
    }
    return Array.from(set).sort();
  }, [snapshot.modules]);

  const filteredModules = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return snapshot.modules.filter((mod) => {
      if (selectedCategory && mod.category !== selectedCategory) return false;
      if (!needle) return true;
      const hay = `${mod.id} ${mod.name} ${mod.summary ?? ''} ${(mod.tags ?? []).join(' ')}`.toLowerCase();
      return hay.includes(needle);
    });
  }, [snapshot.modules, selectedCategory, query]);

  const installableFiltered = useMemo(
    () => filteredModules.filter((m) => isSelectable(m.status)),
    [filteredModules],
  );

  const openSubscribeDialog = () => {
    setSubscribeError('');
    setSubscribeOpen(true);
  };

  const handleSubscribe = async () => {
    const ref = subscribeInput.trim();
    if (!ref || subscribing || !bridge.candidateSubscribe) return;
    setSubscribing(true);
    setSubscribeError('');
    try {
      const source = await bridge.candidateSubscribe(ref);
      setSubscribeInput('');
      setSubscribeOpen(false);
      showToast(
        formatCjkSpacing(t('candidateSourceSubscribedNotice', { name: source.name })),
        'success',
      );
      await loadSnapshot();
    } catch (err) {
      const message = asHostFailure(err).message;
      setSubscribeError(message);
      showToast(message, 'error');
    } finally {
      setSubscribing(false);
    }
  };

  const handleRefresh = async (reference?: string) => {
    if (refreshing || !bridge.candidateRefresh) return;
    setRefreshing(true);
    try {
      const next = await bridge.candidateRefresh(reference ?? null);
      applySnapshot(next);
      showToast(t('candidateRefreshedNotice'), 'info');
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setRefreshing(false);
    }
  };

  const handleToggleSource = async (source: CandidateSourceView, enabled: boolean) => {
    if (busySource || !bridge.candidateSetEnabled) return;
    setBusySource(source.reference);
    try {
      await bridge.candidateSetEnabled(source.reference, enabled);
      await loadSnapshot();
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setBusySource(null);
    }
  };

  const handleUnsubscribe = async (source: CandidateSourceView) => {
    if (busySource || !bridge.candidateUnsubscribe) return;
    setBusySource(source.reference);
    try {
      await bridge.candidateUnsubscribe(source.reference);
      setExpandedSource((prev) => (prev === source.reference ? null : prev));
      showToast(
        formatCjkSpacing(t('candidateSourceRemovedNotice', { name: source.name })),
        'info',
      );
      await loadSnapshot();
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setBusySource(null);
    }
  };

  const toggleSelectRef = (ref: string) => {
    setSelectedRefs((prev) => {
      const next = new Set(prev);
      if (next.has(ref)) next.delete(ref);
      else next.add(ref);
      return next;
    });
  };

  const handleSelectAllInstallable = () => {
    setSelectedRefs((prev) => {
      const next = new Set(prev);
      for (const mod of installableFiltered) {
        next.add(mod.reference);
      }
      return next;
    });
  };

  const applyBatchReport = (report: Awaited<ReturnType<NonNullable<HostBridge['moduleInstallBatch']>>>) => {
    const nextErrors: Record<string, string> = {};
    const remainingSelected = new Set<string>();
    let pendingCount = 0;
    for (const item of report.results) {
      if (item.error) {
        nextErrors[item.spec] = item.error;
        remainingSelected.add(item.spec);
      } else if (item.report?.pending && item.report.pending.length > 0) {
        pendingCount += 1;
      }
    }
    setItemErrors(nextErrors);
    setSelectedRefs(remainingSelected);

    if (report.results.length === 0) {
      showToast(t('candidateUpToDateNotice'), 'info');
    } else if (report.failed > 0) {
      showToast(
        t('candidateBatchPartial', {
          succeeded: report.succeeded,
          failed: report.failed,
        }),
        'warning',
      );
    } else if (pendingCount > 0) {
      showToast(
        t('candidateBatchPending', {
          succeeded: report.succeeded,
          pending: pendingCount,
        }),
        'info',
      );
    } else {
      showToast(t('candidateBatchSuccess', { count: report.succeeded }), 'success');
    }
  };

  const handleBatchInstall = async () => {
    if (installing || selectedRefs.size === 0 || !bridge.moduleInstallBatch) return;
    const specs = Array.from(selectedRefs);
    setInstalling(true);
    setItemErrors({});
    try {
      const report = await bridge.moduleInstallBatch(specs);
      applyBatchReport(report);
      await Promise.all([onRefreshModules(), loadSnapshot()]);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setInstalling(false);
    }
  };

  const updatableCount = useMemo(
    () => snapshot.modules.filter((m) => m.status === 'update_available').length,
    [snapshot.modules],
  );

  const handleUpgradeAll = async () => {
    if (installing || updatableCount === 0 || !bridge.candidateUpgrade) return;
    setInstalling(true);
    setItemErrors({});
    try {
      const report = await bridge.candidateUpgrade(false);
      applyBatchReport(report);
      await Promise.all([onRefreshModules(), loadSnapshot()]);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setInstalling(false);
    }
  };

  return (
    <m.section
      key="candidates"
      data-testid="candidates-view"
      custom={drillDirection}
      variants={DRILL_SLIDE_VARIANTS}
      initial="initial"
      animate="animate"
      exit="exit"
      className="mx-auto flex w-full max-w-[620px] flex-1 flex-col gap-5 px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
    >
      <header
        data-testid="candidates-header"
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
                data-testid="candidates-back-btn"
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
            {t('candidateStoreTitle')}
          </h1>
          <div className="mt-0.5 truncate text-[12px] text-muted-foreground tabular-nums">
            {formatCjkSpacing(
              t('candidateStoreSubtitle', {
                sources: snapshot.sources.length,
                modules: snapshot.modules.length,
              }),
            )}
          </div>
        </div>
      </header>

      <GlassSection variant="card" aria-label={t('candidateSourcesTitle')} data-testid="candidates-sources-card">
        <GlassSectionHeader
          title={t('candidateSourcesTitle')}
          count={snapshot.sources.length}
          actions={
            <div className="flex shrink-0 items-center gap-1.5">
              <IconButton
                variant="tonal"
                size="sm"
                label={t('candidateRefreshAll')}
                data-testid="candidates-refresh-btn"
                disabled={refreshing || snapshot.sources.length === 0}
                onClick={() => void handleRefresh()}
              >
                <RefreshCw size={14} className={cn(refreshing && 'animate-spin')} />
              </IconButton>
              <Button
                variant="cobalt"
                size="sm"
                data-testid="candidates-sources-add-btn"
                onClick={openSubscribeDialog}
              >
                <Plus size={13} />
                <span>{t('candidateAddSourceAction')}</span>
              </Button>
            </div>
          }
        />

        {snapshot.sources.length === 0 ? (
          <GlassSectionEmpty>{formatCjkSpacing(t('candidateSourcesEmpty'))}</GlassSectionEmpty>
        ) : (
          snapshot.sources.map((src) => {
            const expanded = expandedSource === src.reference;
            const isBusy = busySource === src.reference;
            const dotClass = !src.enabled
              ? 'bg-slate-400 dark:bg-slate-500'
              : src.last_error
                ? 'bg-destructive'
                : 'bg-emerald-500';
            const stateLabel = !src.enabled
              ? t('candidateSourceDisabled')
              : src.last_error
                ? t('candidateSourceError')
                : t('candidateSourceActive');

            return (
              <div key={src.reference} data-testid={`candidate-source-row-${src.reference}`} className="flex flex-col">
                <div className="ride-pressable-row relative flex min-h-[52px] min-w-0 items-center justify-between gap-3 px-4 py-2.5">
                  <button
                    type="button"
                    aria-expanded={expanded}
                    data-testid={`candidate-source-expand-${src.reference}`}
                    onClick={() => setExpandedSource(expanded ? null : src.reference)}
                    className="flex min-w-0 flex-1 items-center gap-2.5 text-left outline-none cursor-pointer after:absolute after:inset-0 after:content-[''] focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
                  >
                    <ChevronRight
                      size={14}
                      aria-hidden="true"
                      className={cn(
                        'shrink-0 text-muted-foreground transition-transform duration-150',
                        expanded && 'rotate-90',
                      )}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="flex min-w-0 items-center gap-2">
                        <span className="min-w-0 truncate text-sm font-medium text-foreground">
                          {src.name}
                        </span>
                      </div>
                      <div className="truncate font-mono text-[11px] text-muted-foreground">
                        {src.reference}
                      </div>
                    </div>
                  </button>

                  <div className="relative z-10 flex shrink-0 items-center gap-2.5">
                    <span className="hidden items-center gap-1.5 text-xs text-muted-foreground sm:inline-flex">
                      <span aria-hidden="true" className={cn('size-1.5 rounded-full', dotClass)} />
                      <span>{stateLabel}</span>
                      <span className="font-mono tabular-nums">({src.module_count})</span>
                    </span>
                    <Switch
                      aria-label={src.name}
                      data-testid={`candidate-source-switch-${src.reference}`}
                      checked={src.enabled}
                      disabled={isBusy}
                      onCheckedChange={(checked) => void handleToggleSource(src, checked)}
                    />
                  </div>
                </div>

                <AnimatePresence initial={false}>
                  {expanded && (
                    <m.div
                      key="source-detail"
                      initial={{ height: 0, opacity: 0 }}
                      animate={{
                        height: 'auto',
                        opacity: 1,
                        transition: SPRING_DISCLOSURE.enter,
                      }}
                      exit={{
                        height: 0,
                        opacity: 0,
                        transition: SPRING_DISCLOSURE.exit,
                      }}
                      className="overflow-hidden"
                    >
                      <div className="flex flex-col gap-2 bg-glass-inset px-4 py-3 text-xs">
                        {src.description && (
                          <p className="m-0 text-muted-foreground">{src.description}</p>
                        )}
                        {src.digest && (
                          <div className="truncate font-mono text-[11px] text-muted-foreground select-text">
                            {src.digest}
                          </div>
                        )}
                        {src.last_error && (
                          <div className="text-destructive select-text">{src.last_error}</div>
                        )}
                        <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
                          <Button
                            variant="tonal"
                            size="xs"
                            disabled={refreshing || isBusy}
                            onClick={() => void handleRefresh(src.reference)}
                          >
                            {t('modulesRefresh')}
                          </Button>
                          <Button
                            variant="destructive"
                            size="xs"
                            data-testid={`candidate-source-remove-${src.reference}`}
                            disabled={isBusy}
                            onClick={() => void handleUnsubscribe(src)}
                          >
                            {t('candidateSourceRemove')}
                          </Button>
                        </div>
                      </div>
                    </m.div>
                  )}
                </AnimatePresence>
              </div>
            );
          })
        )}
      </GlassSection>

      <GlassSection variant="card" aria-label={t('candidateModulesTitle')} data-testid="candidates-modules-card">
        <GlassSectionHeader
          title={t('candidateModulesTitle')}
          count={filteredModules.length}
          actions={
            updatableCount > 0 || installableFiltered.length > 0 ? (
              <div className="flex shrink-0 items-center gap-1.5">
                {installableFiltered.length > 0 && (
                  <Button
                    variant="tonal"
                    size="sm"
                    data-testid="candidates-select-all-btn"
                    disabled={installing}
                    onClick={handleSelectAllInstallable}
                  >
                    {t('candidateSelectAllInstallable')}
                  </Button>
                )}
                {updatableCount > 0 && bridge.candidateUpgrade && (
                  <Button
                    variant="cobalt"
                    size="sm"
                    data-testid="candidates-upgrade-all-btn"
                    disabled={installing}
                    onClick={() => void handleUpgradeAll()}
                  >
                    {t('candidateUpgradeAll', { count: updatableCount })}
                  </Button>
                )}
              </div>
            ) : undefined
          }
        />

        {snapshot.modules.length > 0 && (
          <div className="flex flex-col gap-2.5 px-4 py-3">
            <TextField
              placeholder={t('candidateSearchPlaceholder')}
              data-testid="candidates-search-input"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            {categories.length > 0 && (
              <div className="flex flex-wrap items-center gap-1.5">
                <Chip
                  variant="filter"
                  selected={selectedCategory === null}
                  onClick={() => setSelectedCategory(null)}
                >
                  {t('candidateAllCategories')}
                </Chip>
                {categories.map((cat) => (
                  <Chip
                    key={cat}
                    variant="filter"
                    selected={selectedCategory === cat}
                    onClick={() => setSelectedCategory(selectedCategory === cat ? null : cat)}
                  >
                    {cat}
                  </Chip>
                ))}
              </div>
            )}
          </div>
        )}

        {loading ? (
          <GlassSectionEmpty>
            <ProgressRing size={16} />
          </GlassSectionEmpty>
        ) : snapshot.modules.length === 0 ? (
          <GlassSectionEmpty>{formatCjkSpacing(t('candidateModulesEmpty'))}</GlassSectionEmpty>
        ) : filteredModules.length === 0 ? (
          <GlassSectionEmpty>{t('candidateModulesNoMatch')}</GlassSectionEmpty>
        ) : (
          filteredModules.map((mod) => {
            const selectable = isSelectable(mod.status);
            const checked = selectedRefs.has(mod.reference);
            const status = moduleStatusMeta(t, mod);
            const hasDangerous = (mod.permissions?.length ?? 0) > 0;
            const rowErr = itemErrors[mod.reference];

            return (
              <div
                key={mod.id}
                data-testid={`candidate-module-row-${mod.id}`}
                className="flex flex-col"
              >
                <button
                  type="button"
                  disabled={!selectable || installing}
                  aria-pressed={selectable ? checked : undefined}
                  data-testid={`candidate-module-select-${mod.id}`}
                  onClick={() => {
                    if (selectable) toggleSelectRef(mod.reference);
                  }}
                  className={cn(
                    'ride-pressable-row flex min-h-[56px] w-full min-w-0 items-start gap-3 px-4 py-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring',
                    selectable ? 'cursor-pointer' : 'cursor-default opacity-80',
                  )}
                >
                  <span
                    aria-hidden="true"
                    className={cn(
                      'mt-0.5 inline-flex size-4 shrink-0 items-center justify-center rounded border transition-colors',
                      checked
                        ? 'border-primary bg-primary text-primary-foreground'
                        : 'border-glass-lead-line bg-glass-control',
                      !selectable && 'opacity-40',
                    )}
                  >
                    {checked && <Check size={12} strokeWidth={2.5} />}
                  </span>

                  <div className="min-w-0 flex-1">
                    <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1">
                      <span className="min-w-0 truncate text-sm font-medium text-foreground">
                        {mod.name}
                      </span>
                      <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                        {mod.version}
                      </span>
                      {mod.is_meta && (
                        <Badge variant="secondary" className="shrink-0">
                          {t('candidateMetaBadge')}
                        </Badge>
                      )}
                      {hasDangerous && (
                        <Badge variant="warning" className="shrink-0 gap-1">
                          <ShieldAlert size={11} />
                          <span>{t('candidatePermissionsHint')}</span>
                        </Badge>
                      )}
                    </div>
                    {mod.summary && (
                      <p className="m-0 mt-0.5 text-xs text-muted-foreground">{mod.summary}</p>
                    )}
                    <div className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2.5 gap-y-1 text-[11px] text-muted-foreground">
                      <span className="min-w-0 truncate font-mono">{mod.id}</span>
                      <span className="inline-flex shrink-0 items-center gap-1.5">
                        <span
                          aria-hidden="true"
                          className={cn('size-1.5 rounded-full', status.dotClass)}
                        />
                        <span>{status.label}</span>
                        {status.versionRange && (
                          <span
                            data-testid={`candidate-module-version-range-${mod.id}`}
                            className="font-mono tabular-nums"
                          >
                            ({status.versionRange})
                          </span>
                        )}
                      </span>
                    </div>
                    {rowErr && (
                      <p
                        role="alert"
                        data-testid={`candidate-module-error-${mod.id}`}
                        className="m-0 mt-1 text-xs text-destructive"
                      >
                        {rowErr}
                      </p>
                    )}
                  </div>
                </button>
              </div>
            );
          })
        )}
      </GlassSection>

      {selectedRefs.size > 0 && (
        <GlassSection
          variant="card"
          as="div"
          data-testid="candidates-batch-bar"
          className="sticky bottom-3 z-20"
        >
          <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
            <span className="font-mono text-xs font-medium text-foreground tabular-nums">
              {formatCjkSpacing(t('candidateSelectedCount', { count: selectedRefs.size }))}
            </span>
            <div className="flex items-center gap-2">
              <Button
                variant="tonal"
                size="sm"
                disabled={installing}
                data-testid="candidates-clear-selection-btn"
                onClick={() => setSelectedRefs(new Set())}
              >
                {t('candidateClearSelection')}
              </Button>
              <Button
                variant="cobalt"
                size="sm"
                disabled={installing}
                data-testid="candidates-batch-install-btn"
                leadingIcon={
                  installing ? <ProgressRing size={13} /> : <Download size={13} />
                }
                onClick={() => void handleBatchInstall()}
              >
                {t('candidateBatchInstall', { count: selectedRefs.size })}
              </Button>
            </div>
          </div>
        </GlassSection>
      )}

      <Dialog
        open={subscribeOpen}
        onOpenChange={(open) => {
          if (!open && subscribing) return;
          setSubscribeOpen(open);
        }}
        dismissible={!subscribing}
        title={t('candidateAddSourceAction')}
        description={formatCjkSpacing(t('candidateAddSourceDesc'))}
        actions={
          <>
            <Button
              variant="tonal"
              disabled={subscribing}
              onClick={() => setSubscribeOpen(false)}
            >
              {t('cancel')}
            </Button>
            <Button
              variant="default"
              disabled={subscribing || !subscribeInput.trim()}
              data-testid="candidates-subscribe-submit-btn"
              leadingIcon={subscribing ? <ProgressRing size={14} /> : undefined}
              onClick={() => void handleSubscribe()}
            >
              {t('candidateAddSourceAction')}
            </Button>
          </>
        }
      >
        <TextField
          ref={subscribeInputRef}
          label={formatCjkSpacing(t('candidateAddSourceLabel'))}
          placeholder={t('candidateAddSourceHint')}
          data-testid="candidates-subscribe-input"
          value={subscribeInput}
          disabled={subscribing}
          errorText={subscribeError || undefined}
          onChange={(e) => {
            setSubscribeInput(e.target.value);
            if (subscribeError) setSubscribeError('');
          }}
          onKeyDown={(e) => {
            if (e.key === 'Enter') void handleSubscribe();
          }}
        />
      </Dialog>
    </m.section>
  );
}
