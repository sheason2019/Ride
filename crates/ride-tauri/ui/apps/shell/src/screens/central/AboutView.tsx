import { useCallback, useEffect, useMemo, useState } from 'react';
import {
  AlertCircle,
  ArrowLeft,
  ChevronRight,
  ExternalLink,
  Search,
} from 'lucide-react';
import * as m from 'motion/react-m';
import { useTranslation } from 'react-i18next';
import {
  Button,
  Collapsible,
  CollapsibleContent,
  DRILL_SLIDE_VARIANTS,
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  IconButton,
  ProgressRing,
  TextField,
  Tooltip,
  TooltipContent,
  TooltipTrigger,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import type { HostBridge } from '../../state/hostBridge';
import { asHostFailure } from '../../state/hostBridge';
import type { AboutReport, AboutSourceSummary, AggregatedDependency } from '../../state/hostTypes';
import type { AppUpdaterController } from '../../state/useAppUpdater';
import { AppUpdateSection } from './AppUpdateSection';

export interface AboutViewProps {
  bridge: HostBridge;
  updater?: AppUpdaterController;
  drillDirection: number;
  onBack: () => void;
}

const RIDE_GITHUB_URL = 'https://github.com/sheason2019/ride';
const RIDE_GITHUB_LABEL = 'github.com/sheason2019/ride';
const INITIAL_MODULE_ROWS = 60;

interface ModuleDepEntry extends AggregatedDependency {
  spdxIds: string[];
}

interface ModuleGroupEntry {
  source: AboutSourceSummary;
  deps: ModuleDepEntry[];
}

interface LicenseDialogState {
  expr: string;
  texts: { id: string; text: string }[];
}

function formatVersionLine(version?: string, gitSha?: string): string {
  const parts: string[] = [];
  if (version) parts.push(`v${version}`);
  if (gitSha && gitSha !== 'unknown') parts.push(`(${gitSha})`);
  return parts.join(' ') || '—';
}

function splitSpdxIds(expr: string): string[] {
  return expr
    .split(/[\s()]+/)
    .filter((tok) => tok.length > 0 && tok !== 'OR' && tok !== 'AND' && tok !== 'WITH');
}

function collectTextsForIds(
  spdxIds: string[],
  licenseTexts?: Record<string, string>,
): { id: string; text: string }[] {
  if (!licenseTexts) return [];
  const out: { id: string; text: string }[] = [];
  for (const id of spdxIds) {
    const text = licenseTexts[id];
    if (text) out.push({ id, text });
  }
  return out;
}

export function AboutView({ bridge, updater, drillDirection, onBack }: AboutViewProps) {
  const { t } = useTranslation();
  const [report, setReport] = useState<AboutReport | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  const [openModules, setOpenModules] = useState<Record<string, boolean>>({});
  const [searchOverrides, setSearchOverrides] = useState<Record<string, boolean>>({});
  const [expandedModules, setExpandedModules] = useState<Record<string, boolean>>({});
  const [activeLicense, setActiveLicense] = useState<LicenseDialogState | null>(null);

  const fetchAbout = useCallback(async () => {
    if (!bridge.aboutInfo) {
      setLoadError('about_info is unavailable on this host');
      setLoading(false);
      return;
    }
    setLoading(true);
    setLoadError(null);
    try {
      const data = await bridge.aboutInfo();
      setReport(data);
    } catch (err) {
      setLoadError(asHostFailure(err).message);
    } finally {
      setLoading(false);
    }
  }, [bridge]);

  useEffect(() => {
    void fetchAbout();
  }, [fetchAbout]);

  const moduleGroups = useMemo<ModuleGroupEntry[]>(() => {
    if (!report) return [];
    const bySource = new Map<string, ModuleDepEntry[]>();
    for (const src of report.sources) {
      bySource.set(src.id, []);
    }
    for (const group of report.license_groups) {
      for (const dep of group.dependencies) {
        const entry: ModuleDepEntry = { ...dep, spdxIds: group.spdx_ids };
        for (const srcId of dep.used_by) {
          let list = bySource.get(srcId);
          if (!list) {
            list = [];
            bySource.set(srcId, list);
          }
          list.push(entry);
        }
      }
    }
    return report.sources.map((source) => {
      const deps = bySource.get(source.id) ?? [];
      deps.sort((a, b) => {
        const cmp = a.name.toLowerCase().localeCompare(b.name.toLowerCase());
        if (cmp !== 0) return cmp;
        const nameCmp = a.name.localeCompare(b.name);
        if (nameCmp !== 0) return nameCmp;
        return (a.version ?? '').localeCompare(b.version ?? '');
      });
      return { source, deps };
    });
  }, [report]);

  const trimmedQuery = query.trim().toLowerCase();
  const isSearching = trimmedQuery.length > 0;

  const visibleModules = useMemo<ModuleGroupEntry[]>(() => {
    if (!isSearching) return moduleGroups;
    const hostLabel = t('aboutHostSourceName').toLowerCase();
    const out: ModuleGroupEntry[] = [];
    for (const mod of moduleGroups) {
      const sourceMatches =
        mod.source.id.toLowerCase().includes(trimmedQuery) ||
        (mod.source.license?.toLowerCase().includes(trimmedQuery) ?? false) ||
        (mod.source.kind === 'host' && hostLabel.includes(trimmedQuery));
      if (sourceMatches) {
        out.push(mod);
        continue;
      }
      const deps = mod.deps.filter(
        (dep) =>
          dep.name.toLowerCase().includes(trimmedQuery) ||
          dep.license.toLowerCase().includes(trimmedQuery) ||
          (dep.version?.toLowerCase().includes(trimmedQuery) ?? false),
      );
      if (deps.length > 0) {
        out.push({ source: mod.source, deps });
      }
    }
    return out;
  }, [moduleGroups, isSearching, trimmedQuery, t]);

  const appLicenseTexts = useMemo(() => {
    if (!report) return [];
    return collectTextsForIds(splitSpdxIds(report.app_license), report.license_texts);
  }, [report]);

  const toggleModule = (id: string) => {
    if (isSearching) {
      setSearchOverrides((prev) => {
        const current = prev[id] ?? true;
        return { ...prev, [id]: !current };
      });
      return;
    }
    setOpenModules((prev) => ({ ...prev, [id]: !prev[id] }));
  };

  return (
    <m.section
      key="about"
      data-testid="about-view"
      custom={drillDirection}
      variants={DRILL_SLIDE_VARIANTS}
      initial="initial"
      animate="animate"
      exit="exit"
      className="mx-auto flex w-full max-w-[620px] flex-1 flex-col gap-5 px-5 pt-12 pb-20 sm:px-8 sm:pt-14"
    >
      <header className="flex min-w-0 items-center gap-3 px-1">
        <Tooltip>
          <TooltipTrigger
            render={
              <IconButton
                variant="tonal"
                size="default"
                label={t('backLabel')}
                title=""
                data-testid="about-back-btn"
                onClick={onBack}
              >
                <ArrowLeft size={16} strokeWidth={1.75} aria-hidden="true" />
              </IconButton>
            }
          />
          <TooltipContent side="top">{t('backLabel')}</TooltipContent>
        </Tooltip>

        <h1 className="m-0 min-w-0 flex-1 truncate text-[22px] leading-snug font-medium tracking-tight text-foreground sm:text-[24px]">
          {t('aboutTitle')}
        </h1>
      </header>

      {loading ? (
        <GlassSection variant="card">
          <GlassSectionEmpty>
            <span className="inline-flex items-center gap-2">
              <ProgressRing size={14} />
              {t('aboutLoading')}
            </span>
          </GlassSectionEmpty>
        </GlassSection>
      ) : loadError && !report ? (
        <>
          <GlassSection variant="card">
            <GlassSectionHeader title={t('aboutTitle')} />
            <div
              role="alert"
              className="glass-mosaic-rose flex items-start gap-2 px-4 py-3 text-xs text-destructive"
            >
              <AlertCircle size={14} className="mt-0.5 shrink-0" aria-hidden="true" />
              <span className="select-text">{loadError}</span>
            </div>
            <GlassSectionEmpty
              action={
                <Button variant="cobalt" size="sm" onClick={() => void fetchAbout()}>
                  {t('retry')}
                </Button>
              }
            >
              {t('aboutLoadFailed')}
            </GlassSectionEmpty>
          </GlassSection>
          {updater ? <AppUpdateSection updater={updater} /> : null}
        </>
      ) : report ? (
        <>
          <GlassSection variant="card" data-testid="about-hero-section">
            <div className="flex flex-col items-center gap-3 px-6 pt-7 pb-6 text-center">
              <img
                src="/apple-touch-icon.png"
                alt="Ride"
                className="size-16 rounded-2xl object-cover"
              />
              <div className="flex flex-col gap-1">
                <h2 className="m-0 text-[20px] leading-tight font-semibold tracking-tight text-foreground">
                  Ride
                </h2>
                <p className="m-0 text-xs text-muted-foreground">{t('aboutHeroTagline')}</p>
              </div>
            </div>

            <div className="flex min-h-[52px] flex-wrap items-center justify-between gap-2 px-4 py-2.5">
              <span className="text-xs font-medium text-foreground">
                {t('aboutVersionLabel')}
              </span>
              <span
                data-testid="about-peer-build"
                className="font-mono text-xs text-muted-foreground tabular-nums select-text"
              >
                {formatVersionLine(report.peer.version, report.peer.git_sha)}
              </span>
            </div>

            {report.central?.is_remote && (
              <div className="flex min-h-[52px] flex-wrap items-center justify-between gap-2 px-4 py-2.5">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="text-xs font-medium text-foreground">
                    {t('aboutCentralBuild')}
                  </span>
                  <span className="truncate font-mono text-[11px] text-muted-foreground select-text">
                    {report.central.url}
                  </span>
                </div>
                <span
                  data-testid="about-central-build"
                  className="font-mono text-xs text-muted-foreground tabular-nums select-text"
                >
                  {formatVersionLine(report.central.version, report.central.git_sha)}
                </span>
              </div>
            )}

            <div className="flex min-h-[52px] flex-wrap items-center justify-between gap-2 px-4 py-2.5">
              <span className="text-xs font-medium text-foreground">
                {t('aboutLicenseLabel')}
              </span>
              {appLicenseTexts.length > 0 ? (
                <button
                  type="button"
                  data-testid="about-app-license"
                  onClick={() =>
                    setActiveLicense({ expr: report.app_license, texts: appLicenseTexts })
                  }
                  className="cursor-pointer rounded-md bg-glass-control px-2 py-0.5 font-mono text-xs text-foreground transition-colors hover:bg-glass-control-hover active:bg-glass-control-active focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  {report.app_license}
                </button>
              ) : (
                <span
                  data-testid="about-app-license"
                  className="font-mono text-xs text-muted-foreground select-text"
                >
                  {report.app_license}
                </span>
              )}
            </div>

            <a
              href={RIDE_GITHUB_URL}
              target="_blank"
              rel="noopener noreferrer"
              data-testid="about-github-link"
              className="ride-pressable-row flex min-h-[52px] items-center justify-between gap-3 px-4 py-2.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
            >
              <span className="text-xs font-medium text-foreground">GitHub</span>
              <span className="inline-flex min-w-0 items-center gap-1.5 font-mono text-xs text-muted-foreground">
                <span className="truncate">{RIDE_GITHUB_LABEL}</span>
                <ExternalLink size={12} className="shrink-0" aria-hidden="true" />
              </span>
            </a>
          </GlassSection>

          {updater ? <AppUpdateSection updater={updater} peer={report?.peer} /> : null}

          <GlassSection variant="card" data-testid="about-dependencies-section">
            <GlassSectionHeader title={t('aboutDepsTitle')} count={visibleModules.length} />

            <div className="px-4 py-2.5">
              <TextField
                aria-label={t('aboutSearchLabel')}
                placeholder={t('aboutSearchPlaceholder')}
                data-testid="about-search-input"
                leadingIcon={<Search size={14} aria-hidden="true" />}
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                  setSearchOverrides({});
                }}
              />
            </div>

            {report.warnings && report.warnings.length > 0 && (
              <div
                role="alert"
                data-testid="about-warnings-banner"
                className="glass-mosaic-rose flex flex-col gap-1 px-4 py-3 text-xs text-destructive"
              >
                {report.warnings.map((w, idx) => (
                  <div key={`${w.source}-${idx}`} className="flex items-start gap-2">
                    <AlertCircle size={14} className="mt-0.5 shrink-0" aria-hidden="true" />
                    <span className="select-text">
                      <span className="font-mono font-medium">{w.source}</span>: {w.message}
                    </span>
                  </div>
                ))}
              </div>
            )}

            {visibleModules.length === 0 ? (
              <GlassSectionEmpty>{t('aboutNoMatches')}</GlassSectionEmpty>
            ) : (
              visibleModules.map((mod) => {
                const srcId = mod.source.id;
                const encodedSrcId = encodeURIComponent(srcId);
                const isOpen = isSearching
                  ? (searchOverrides[srcId] ?? true)
                  : Boolean(openModules[srcId]);
                const showAll = isSearching || Boolean(expandedModules[srcId]);
                const visibleDeps = showAll
                  ? mod.deps
                  : mod.deps.slice(0, INITIAL_MODULE_ROWS);
                const hiddenCount = mod.deps.length - visibleDeps.length;
                const isHost = mod.source.kind === 'host';
                const hasDeps = mod.deps.length > 0;
                const sourceLicense = mod.source.license;
                const sourceLicenseTexts = sourceLicense
                  ? collectTextsForIds(splitSpdxIds(sourceLicense), report.license_texts)
                  : [];
                const subtitle = isHost
                  ? `${srcId}${mod.source.version ? ` · v${mod.source.version}` : ''}`
                  : mod.source.version
                    ? `v${mod.source.version}`
                    : null;

                const licenseBadge = sourceLicense ? (
                  sourceLicenseTexts.length > 0 ? (
                    <button
                      type="button"
                      title={t('aboutShowLicenseText')}
                      data-testid={`about-source-license-${encodedSrcId}`}
                      onClick={() =>
                        setActiveLicense({ expr: sourceLicense, texts: sourceLicenseTexts })
                      }
                      className="pointer-events-auto shrink-0 cursor-pointer rounded-md bg-glass-control px-2 py-0.5 font-mono text-[10.5px] text-foreground transition-colors hover:bg-glass-control-hover active:bg-glass-control-active focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                    >
                      {sourceLicense}
                    </button>
                  ) : (
                    <span
                      data-testid={`about-source-license-${encodedSrcId}`}
                      className="pointer-events-auto shrink-0 font-mono text-[10.5px] text-muted-foreground select-text"
                    >
                      {sourceLicense}
                    </span>
                  )
                ) : null;

                return (
                  <div key={srcId} className="min-w-0">
                    {hasDeps ? (
                      <div
                        data-testid={`about-module-row-${encodedSrcId}`}
                        className="ride-pressable-row relative flex min-h-[52px] min-w-0 items-center justify-between gap-3 px-4 py-2.5"
                      >
                        <button
                          type="button"
                          aria-expanded={isOpen}
                          data-testid={`about-module-toggle-${encodedSrcId}`}
                          onClick={() => toggleModule(srcId)}
                          className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 text-left outline-none after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring/50"
                        >
                          <div className="min-w-0 flex-1">
                            <div
                              className={cn(
                                'truncate text-[13px] leading-snug font-medium text-foreground',
                                !isHost && 'font-mono',
                              )}
                            >
                              {isHost ? t('aboutHostSourceName') : srcId}
                            </div>
                            {subtitle && (
                              <div className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground tabular-nums">
                                {subtitle}
                              </div>
                            )}
                          </div>
                        </button>
                        <div className="pointer-events-none relative z-10 flex shrink-0 items-center justify-end gap-2">
                          {!isHost && licenseBadge}
                          <span className="shrink-0 font-mono text-xs text-muted-foreground tabular-nums">
                            {mod.deps.length}
                          </span>
                          <ChevronRight
                            size={15}
                            aria-hidden="true"
                            data-testid={`about-module-chevron-${encodedSrcId}`}
                            className={cn(
                              'shrink-0 text-muted-foreground transition-transform duration-200 ease-[var(--ease-out-quint)] motion-reduce:transition-none',
                              isOpen && 'rotate-90 text-foreground',
                            )}
                          />
                        </div>
                      </div>
                    ) : (
                      <div
                        data-testid={`about-module-static-${encodedSrcId}`}
                        className="flex min-h-[52px] w-full items-center justify-between gap-3 px-4 py-2.5"
                      >
                        <div className="min-w-0 flex-1">
                          <div
                            className={cn(
                              'truncate text-[13px] leading-snug font-medium text-foreground',
                              !isHost && 'font-mono',
                            )}
                          >
                            {isHost ? t('aboutHostSourceName') : srcId}
                          </div>
                          {subtitle && (
                            <div className="mt-0.5 truncate font-mono text-[11px] text-muted-foreground tabular-nums">
                              {subtitle}
                            </div>
                          )}
                        </div>
                        {licenseBadge}
                      </div>
                    )}

                    {hasDeps && (
                      <Collapsible open={isOpen}>
                        <CollapsibleContent>
                          <div className="px-4 pt-1 pb-3.5">
                            <GlassSection
                              variant="inset"
                              data-testid={`about-module-deps-${encodedSrcId}`}
                            >
                              {visibleDeps.length === 0 ? (
                                <GlassSectionEmpty compact>{t('aboutNoMatches')}</GlassSectionEmpty>
                              ) : (
                                visibleDeps.map((dep) => {
                                  const texts = collectTextsForIds(
                                    dep.spdxIds,
                                    report.license_texts,
                                  );
                                  const depKey = `${dep.name}@${dep.version ?? ''}::${dep.license}`;
                                  return (
                                    <div
                                      key={depKey}
                                      className="flex min-h-11 flex-wrap items-center justify-between gap-x-3 gap-y-1 px-3.5 py-2"
                                    >
                                      <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                                        <div className="flex min-w-0 flex-wrap items-baseline gap-1.5">
                                          <span className="truncate font-mono text-xs font-medium text-foreground select-text">
                                            {dep.name}
                                          </span>
                                          {dep.version && (
                                            <span className="font-mono text-[11px] text-muted-foreground tabular-nums select-text">
                                              {dep.version}
                                            </span>
                                          )}
                                          {dep.repository && (
                                            <a
                                              href={dep.repository}
                                              target="_blank"
                                              rel="noopener noreferrer"
                                              aria-label={dep.repository}
                                              title={dep.repository}
                                              className="inline-flex shrink-0 items-center text-muted-foreground transition-colors hover:text-foreground"
                                            >
                                              <ExternalLink size={11} aria-hidden="true" />
                                            </a>
                                          )}
                                        </div>
                                        {dep.notices && dep.notices.length > 0 && (
                                          <div className="flex flex-col gap-0.5 text-[11px] text-muted-foreground select-text">
                                            {dep.notices.map((notice, idx) => (
                                              <span key={idx} className="whitespace-pre-wrap">
                                                {notice}
                                              </span>
                                            ))}
                                          </div>
                                        )}
                                      </div>

                                      {texts.length > 0 ? (
                                        <button
                                          type="button"
                                          title={t('aboutShowLicenseText')}
                                          data-testid={`about-dep-license-${encodedSrcId}-${encodeURIComponent(dep.name)}`}
                                          onClick={() =>
                                            setActiveLicense({ expr: dep.license, texts })
                                          }
                                          className="shrink-0 cursor-pointer rounded-md bg-glass-control px-2 py-0.5 font-mono text-[10.5px] text-foreground transition-colors hover:bg-glass-control-hover active:bg-glass-control-active focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                                        >
                                          {dep.license}
                                        </button>
                                      ) : (
                                        <span className="shrink-0 font-mono text-[10.5px] text-muted-foreground select-text">
                                          {dep.license}
                                        </span>
                                      )}
                                    </div>
                                  );
                                })
                              )}

                              {hiddenCount > 0 && (
                                <button
                                  type="button"
                                  data-testid={`about-expand-module-${encodedSrcId}`}
                                  onClick={() =>
                                    setExpandedModules((prev) => ({ ...prev, [srcId]: true }))
                                  }
                                  className="ride-pressable-row flex min-h-11 w-full cursor-pointer items-center justify-center px-3.5 py-2 text-xs font-medium text-primary outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring/50"
                                >
                                  {formatCjkSpacing(t('aboutShowMoreDeps', { count: hiddenCount }))}
                                </button>
                              )}
                            </GlassSection>
                          </div>
                        </CollapsibleContent>
                      </Collapsible>
                    )}
                  </div>
                );
              })
            )}
          </GlassSection>

          <Dialog
            open={activeLicense !== null}
            onOpenChange={(open) => {
              if (!open) setActiveLicense(null);
            }}
          >
            <DialogContent className="max-w-2xl">
              <DialogHeader className="pr-10">
                <DialogTitle className="font-mono break-all">
                  {activeLicense?.expr}
                </DialogTitle>
              </DialogHeader>
              <div className="flex flex-col gap-3">
                {activeLicense?.texts.map(({ id, text }) => (
                  <GlassSection
                    key={id}
                    variant="inset"
                    data-testid={`about-license-text-${encodeURIComponent(id)}`}
                  >
                    <GlassSectionHeader
                      compact
                      headingAs="h3"
                      title={
                        <span className="font-mono text-xs">
                          {formatCjkSpacing(t('aboutStandardLicenseTitle', { id }))}
                        </span>
                      }
                    />
                    <pre className="m-0 max-h-72 overflow-y-auto px-3.5 py-2.5 font-mono text-[11px] leading-relaxed whitespace-pre-wrap text-muted-foreground select-text">
                      {text}
                    </pre>
                  </GlassSection>
                ))}
              </div>
            </DialogContent>
          </Dialog>
        </>
      ) : null}
    </m.section>
  );
}
