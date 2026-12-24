import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  ArrowLeft,
  Check,
  ChevronRight,
  Layers,
  Package,
  Plus,
  ShieldAlert,
} from 'lucide-react';
import { AnimatePresence } from 'motion/react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Button,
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
  CandidateModuleView,
  CandidateSourceView,
  ModuleView,
} from '../../state/hostTypes';
import { useBackHandler } from '../../state/backStack';
import { CandidateModuleDetailView } from './CandidateModuleDetailView';
import { CandidateSourceDetailView } from './CandidateSourceDetailView';

export interface CandidatesViewProps {
  bridge: HostBridge;
  drillDirection: number;
  installedModules?: ModuleView[];
  onBack: () => void;
  onRefreshModules: () => Promise<void>;
}

export function CandidatesView({
  bridge,
  drillDirection,
  installedModules = [],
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
  const [installingRef, setInstallingRef] = useState<string | null>(null);
  const [upgradingAll, setUpgradingAll] = useState(false);
  const [busySource, setBusySource] = useState<string | null>(null);
  const [sourcesOpen, setSourcesOpen] = useState(false);
  const [activeSourceRef, setActiveSourceRef] = useState<string | null>(null);
  const [activeModuleId, setActiveModuleId] = useState<string | null>(null);
  const [subDrillDir, setSubDrillDir] = useState(1);

  const [subscribeOpen, setSubscribeOpen] = useState(false);
  const [subscribeInput, setSubscribeInput] = useState('');
  const [subscribeError, setSubscribeError] = useState('');
  const [subscribing, setSubscribing] = useState(false);
  const subscribeInputRef = useRef<HTMLInputElement | null>(null);

  const [query, setQuery] = useState('');
  const [itemErrors, setItemErrors] = useState<Record<string, string>>({});

  const applySnapshot = useCallback((data: CandidateCatalogSnapshot) => {
    setSnapshot(data);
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
    let cancelled = false;
    void (async () => {
      if (!bridge.candidateList) {
        if (!cancelled) setLoading(false);
        return;
      }
      try {
        const data = await bridge.candidateList();
        if (cancelled) return;
        applySnapshot(data);
        setLoading(false);
        if (bridge.candidateRefresh && data.sources.some((s) => s.enabled)) {
          const fresh = await bridge.candidateRefresh(null);
          if (!cancelled) applySnapshot(fresh);
        }
      } catch (err) {
        if (!cancelled) {
          showToast(asHostFailure(err).message, 'error');
          setLoading(false);
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [applySnapshot, bridge, showToast]);

  const modulesSignature = useMemo(
    () =>
      installedModules
        .map((mod) => `${mod.id}@${mod.version}:${mod.enabled}`)
        .join('|'),
    [installedModules],
  );
  const prevModulesSigRef = useRef(modulesSignature);
  useEffect(() => {
    if (prevModulesSigRef.current === modulesSignature) return;
    prevModulesSigRef.current = modulesSignature;
    void loadSnapshot();
  }, [loadSnapshot, modulesSignature]);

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

  const filteredModules = useMemo(() => {
    const needle = query.trim().toLowerCase();
    const list = !needle
      ? snapshot.modules
      : snapshot.modules.filter((mod) => {
          const hay = `${mod.id} ${mod.name} ${mod.summary ?? ''} ${mod.category ?? ''} ${(mod.tags ?? []).join(' ')}`.toLowerCase();
          return hay.includes(needle);
        });
    const rank = (status: CandidateModuleView['status']): number => {
      if (status === 'update_available') return 0;
      if (status === 'installed') return 1;
      if (status === 'not_installed') return 2;
      return 3;
    };
    return [...list].sort((a, b) => rank(a.status) - rank(b.status));
  }, [snapshot.modules, query]);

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
      setActiveSourceRef((prev) => (prev === source.reference ? null : prev));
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

  const applyBatchReport = (report: Awaited<ReturnType<NonNullable<HostBridge['moduleInstallBatch']>>>) => {
    const nextErrors: Record<string, string> = {};
    let pendingCount = 0;
    for (const item of report.results) {
      if (item.error) {
        nextErrors[item.spec] = item.error;
      } else if (item.report?.pending && item.report.pending.length > 0) {
        pendingCount += 1;
      }
    }
    setItemErrors((prev) => ({ ...prev, ...nextErrors }));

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

  const handleInstallModule = async (mod: CandidateModuleView) => {
    if (installingRef || upgradingAll || !bridge.moduleInstallBatch) return;
    setInstallingRef(mod.reference);
    setItemErrors((prev) => {
      if (!(mod.reference in prev)) return prev;
      const next = { ...prev };
      delete next[mod.reference];
      return next;
    });
    try {
      const report = await bridge.moduleInstallBatch([mod.reference]);
      applyBatchReport(report);
      await Promise.all([onRefreshModules(), loadSnapshot()]);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setInstallingRef(null);
    }
  };

  const updatableCount = useMemo(
    () => snapshot.modules.filter((m) => m.status === 'update_available').length,
    [snapshot.modules],
  );

  const handleUpgradeAll = async () => {
    if (installingRef || upgradingAll || updatableCount === 0 || !bridge.candidateUpgrade) return;
    setUpgradingAll(true);
    setItemErrors({});
    try {
      const report = await bridge.candidateUpgrade(false);
      applyBatchReport(report);
      await Promise.all([onRefreshModules(), loadSnapshot()]);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    } finally {
      setUpgradingAll(false);
    }
  };

  const handleRemoveModule = async (mod: CandidateModuleView, purge: boolean) => {
    if (!bridge.moduleRemove) return;
    try {
      await bridge.moduleRemove(mod.id, purge);
      showToast(formatCjkSpacing(t('moduleRemovedNotice', { name: mod.name })), 'info');
      await Promise.all([onRefreshModules(), loadSnapshot()]);
    } catch (err) {
      showToast(asHostFailure(err).message, 'error');
    }
  };

  const anyInstallBusy = installingRef !== null || upgradingAll;

  const activeSource = useMemo(
    () => (activeSourceRef ? snapshot.sources.find((s) => s.reference === activeSourceRef) ?? null : null),
    [activeSourceRef, snapshot.sources],
  );

  const activeModule = useMemo(
    () => (activeModuleId ? snapshot.modules.find((mod) => mod.id === activeModuleId) ?? null : null),
    [activeModuleId, snapshot.modules],
  );

  if (activeSource) {
    return (
      <CandidateSourceDetailView
        source={activeSource}
        drillDirection={subDrillDir}
        busy={busySource === activeSource.reference}
        onBack={() => {
          setSubDrillDir(-1);
          setActiveSourceRef(null);
        }}
        onToggleEnabled={(enabled) => void handleToggleSource(activeSource, enabled)}
        onUnsubscribe={() => void handleUnsubscribe(activeSource)}
      />
    );
  }

  if (activeModule) {
    const installedMatch = installedModules.find((m) => m.id === activeModule.id) ?? null;
    return (
      <CandidateModuleDetailView
        module={activeModule}
        installedModule={installedMatch}
        drillDirection={subDrillDir}
        busy={installingRef === activeModule.reference || upgradingAll}
        error={itemErrors[activeModule.reference]}
        canRemove={Boolean(bridge.moduleRemove)}
        onBack={() => {
          setSubDrillDir(-1);
          setActiveModuleId(null);
        }}
        onInstall={() => void handleInstallModule(activeModule)}
        onRemove={(purge) => handleRemoveModule(activeModule, purge)}
      />
    );
  }

  return (
    <m.section
      key="candidates"
      data-testid="candidates-view"
      custom={drillDirection}
      variants={DRILL_SLIDE_VARIANTS}
      initial="initial"
      animate="animate"
      exit="exit"
      className="mx-auto flex w-full max-w-[620px] flex-1 flex-col gap-5 px-5 pt-12 pb-8 sm:px-8 sm:pt-14"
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
        <button
          type="button"
          aria-expanded={sourcesOpen}
          data-testid="candidates-sources-accordion-trigger"
          onClick={() => setSourcesOpen((prev) => !prev)}
          className="ride-pressable-row flex min-h-[48px] w-full min-w-0 items-center justify-between gap-2 px-4 py-2.5 text-left outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
        >
          <div className="flex min-w-0 items-center gap-2">
            <ChevronRight
              size={14}
              aria-hidden="true"
              className={cn(
                'shrink-0 text-muted-foreground transition-transform duration-150',
                sourcesOpen && 'rotate-90',
              )}
            />
            <h2 className="m-0 text-sm font-medium text-foreground">
              {t('candidateSourcesTitle')}
            </h2>
            <span className="font-mono text-xs text-muted-foreground tabular-nums">
              {snapshot.sources.length}
            </span>
          </div>
        </button>

        <AnimatePresence initial={false}>
          {sourcesOpen && (
            <m.div
              key="candidates-sources-body"
              data-testid="candidates-sources-body"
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
              <div className="divide-y divide-glass-lead-line-subtle">
                {snapshot.sources.map((src) => {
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
                    <div
                      key={src.reference}
                      data-testid={`candidate-source-row-${src.reference}`}
                      className="ride-pressable-row relative flex min-h-[54px] min-w-0 items-center justify-between gap-3 px-4 py-2.5"
                    >
                      <button
                        type="button"
                        data-testid={`candidate-source-open-${src.reference}`}
                        onClick={() => {
                          setSubDrillDir(1);
                          setActiveSourceRef(src.reference);
                        }}
                        className="flex min-w-0 flex-1 items-center gap-2.5 text-left outline-none cursor-pointer after:absolute after:inset-0 after:content-[''] focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
                      >
                        <span
                          role="img"
                          aria-label={stateLabel}
                          title={stateLabel}
                          className={cn('size-2 shrink-0 rounded-full', dotClass)}
                        />
                        <div className="min-w-0 flex-1">
                          <div className="truncate text-sm font-medium text-foreground">
                            {src.name}
                          </div>
                          <div className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground">
                            {src.reference}
                          </div>
                        </div>
                      </button>

                      <div className="relative z-10 flex shrink-0 items-center gap-2">
                        <Switch
                          aria-label={src.name}
                          data-testid={`candidate-source-switch-${src.reference}`}
                          checked={src.enabled}
                          disabled={isBusy}
                          onCheckedChange={(checked) => void handleToggleSource(src, checked)}
                        />
                        <ChevronRight
                          size={15}
                          aria-hidden="true"
                          className="pointer-events-none shrink-0 text-muted-foreground"
                        />
                      </div>
                    </div>
                  );
                })}

                <button
                  type="button"
                  data-testid="candidates-sources-add-btn"
                  onClick={openSubscribeDialog}
                  className="ride-pressable-row flex min-h-[52px] w-full items-center gap-2.5 px-4 py-2.5 text-left outline-none cursor-pointer focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                >
                  <span className="inline-flex size-4 shrink-0 items-center justify-center text-muted-foreground">
                    <Plus size={15} aria-hidden="true" />
                  </span>
                  <span className="min-w-0 flex-1 truncate text-sm font-medium text-foreground">
                    {t('candidateAddSourceAction')}
                  </span>
                  <ChevronRight
                    size={15}
                    aria-hidden="true"
                    className="shrink-0 text-muted-foreground"
                  />
                </button>
              </div>
            </m.div>
          )}
        </AnimatePresence>
      </GlassSection>

      <GlassSection variant="card" aria-label={t('candidateModulesTitle')} data-testid="candidates-modules-card">
        <GlassSectionHeader
          title={t('candidateModulesTitle')}
          count={filteredModules.length}
          actions={
            updatableCount > 0 && bridge.candidateUpgrade ? (
              <Button
                variant="cobalt"
                size="sm"
                data-testid="candidates-upgrade-all-btn"
                disabled={anyInstallBusy}
                leadingIcon={upgradingAll ? <ProgressRing size={13} /> : undefined}
                onClick={() => void handleUpgradeAll()}
              >
                {t('candidateUpgradeAll', { count: updatableCount })}
              </Button>
            ) : undefined
          }
        />

        {snapshot.modules.length > 0 && (
          <div className="px-4 py-3">
            <TextField
              placeholder={t('candidateSearchPlaceholder')}
              data-testid="candidates-search-input"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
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
            const hasDangerous = (mod.permissions?.length ?? 0) > 0;
            const rowErr = itemErrors[mod.reference];
            const versionRange =
              mod.status === 'update_available' && mod.installed_version
                ? `${mod.installed_version} -> ${mod.version}`
                : undefined;

            return (
              <button
                key={mod.id}
                type="button"
                data-testid={`candidate-module-row-${mod.id}`}
                onClick={() => {
                  setSubDrillDir(1);
                  setActiveModuleId(mod.id);
                }}
                className="ride-pressable-row flex min-h-[60px] w-full min-w-0 cursor-pointer flex-col gap-1 px-4 py-3 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring"
              >
                <div className="flex min-w-0 items-start justify-between gap-3">
                  <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-1.5 gap-y-1">
                    {mod.is_meta ? (
                      <span
                        title={t('candidateMetaBadge')}
                        aria-label={t('candidateMetaBadge')}
                        className="inline-flex shrink-0 items-center text-primary"
                      >
                        <Layers size={14} aria-hidden="true" />
                      </span>
                    ) : (
                      <span
                        aria-hidden="true"
                        className="inline-flex shrink-0 items-center text-muted-foreground"
                      >
                        <Package size={14} />
                      </span>
                    )}
                    <span className="min-w-0 break-words text-sm leading-snug font-medium text-foreground">
                      {mod.name}
                    </span>
                    <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                      {mod.version}
                    </span>
                    {hasDangerous && (
                      <span
                        title={t('candidatePermissionsHint')}
                        aria-label={t('candidatePermissionsHint')}
                        className="inline-flex shrink-0 items-center text-amber-500"
                      >
                        <ShieldAlert size={13} aria-hidden="true" />
                      </span>
                    )}
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5 pt-0.5">
                    {mod.status === 'installed' ? (
                      <span
                        data-testid={`candidate-module-installed-${mod.id}`}
                        className="inline-flex items-center gap-1 text-xs text-muted-foreground"
                      >
                        <Check size={12} className="text-emerald-500" aria-hidden="true" />
                        <span>{t('candidateStatusInstalled')}</span>
                      </span>
                    ) : mod.status === 'update_available' ? (
                      <span
                        data-testid={`candidate-module-updatable-${mod.id}`}
                        className="text-xs font-medium text-sky-600 dark:text-sky-400"
                      >
                        {t('candidateStatusUpdate')}
                      </span>
                    ) : mod.status === 'incompatible' ? (
                      <span
                        data-testid={`candidate-module-incompatible-${mod.id}`}
                        className="text-xs font-medium text-amber-600 dark:text-amber-400"
                      >
                        {t('candidateStatusIncompatible')}
                      </span>
                    ) : null}
                    <ChevronRight
                      size={15}
                      aria-hidden="true"
                      className="shrink-0 text-muted-foreground"
                    />
                  </div>
                </div>

                {mod.summary && (
                  <p className="m-0 text-xs text-muted-foreground">{mod.summary}</p>
                )}
                <div className="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-muted-foreground">
                  <span className="min-w-0 break-all font-mono">{mod.id}</span>
                  {versionRange && (
                    <span
                      data-testid={`candidate-module-version-range-${mod.id}`}
                      className="shrink-0 font-mono text-sky-600 tabular-nums dark:text-sky-400"
                    >
                      {versionRange}
                    </span>
                  )}
                </div>
                {rowErr && (
                  <p
                    role="alert"
                    data-testid={`candidate-module-error-${mod.id}`}
                    className="m-0 text-xs text-destructive"
                  >
                    {rowErr}
                  </p>
                )}
              </button>
            );
          })
        )}
      </GlassSection>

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
