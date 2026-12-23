import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AlertCircle, RefreshCw, Save } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  GlassOutlineNav,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  ProgressRing,
  SafeArea,
  TopFab,
  cn,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';
import { ConfigSchemaForm } from './ConfigSchemaForm';
import {
  OfficialIntegrationsSection,
  type IntegrationDraft,
} from './OfficialIntegrationsSection';
import {
  collectDraftIssues,
  draftToValue,
  fieldValueToDraft,
  formatCjkSpacing,
  pickSchemaText,
  type ConfigApplyResponse,
  type IntegrationEntry,
  type IntegrationsSaveResponse,
  type IntegrationUpdateWire,
  type ModuleConfigEntry,
} from './schemaTypes';

export interface ModuleConfigViewProps {
  sdk: RideModuleSdk;
  agentId?: string | null;
  agentName?: string | null;
  initialSection?: string | null;
  onBack?: () => void;
  onSaved?: (section: string) => void;
}

const INTEGRATIONS_SECTION_KEY = 'official:integrations';
const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';

export function computeActiveSectionKey(
  container: HTMLElement | null,
  orderedKeys: string[],
  sectionElements: Record<string, HTMLElement | null>,
  readingOffsetPx = 112,
): string | null {
  if (orderedKeys.length === 0) return null;
  if (!container || container.scrollTop <= 0) {
    return orderedKeys[0];
  }
  const threshold = container.getBoundingClientRect().top + readingOffsetPx;
  let current = orderedKeys[0];
  for (const key of orderedKeys) {
    const el = sectionElements[key];
    if (!el) continue;
    if (el.getBoundingClientRect().top <= threshold) {
      current = key;
    }
  }
  return current;
}

function entryKey(mod: ModuleConfigEntry): string {
  return `${mod.module_id}:${mod.section}`;
}

function IssueBanner({ issues }: { issues: string[] }) {
  if (issues.length === 0) return null;
  return (
    <div
      role="alert"
      data-testid="config-issues-banner"
      className="glass-mosaic-rose flex flex-col gap-1 rounded-xl px-3.5 py-2.5 text-xs text-destructive"
    >
      {issues.map((issue, idx) => (
        <div key={idx} className="flex items-start gap-2">
          <AlertCircle size={14} className="mt-0.5 shrink-0" />
          <span className="select-text">{issue}</span>
        </div>
      ))}
    </div>
  );
}

export function ModuleConfigView({
  sdk,
  agentId = null,
  agentName = null,
  initialSection,
  onBack,
  onSaved,
}: ModuleConfigViewProps) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();
  const [integrations, setIntegrations] = useState<IntegrationEntry[]>([]);
  const [integrationDrafts, setIntegrationDrafts] = useState<
    Record<string, IntegrationDraft>
  >({});
  const [integrationsIssues, setIntegrationsIssues] = useState<string[]>([]);
  const [modules, setModules] = useState<ModuleConfigEntry[]>([]);
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const [drafts, setDrafts] = useState<Record<string, unknown>>({});
  const [savedSnapshots, setSavedSnapshots] = useState<Record<string, string>>({});
  const [globalIssues, setGlobalIssues] = useState<string[]>([]);
  const [sectionIssues, setSectionIssues] = useState<Record<string, string[]>>({});
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  const scrollContainerRef = useRef<HTMLDivElement | null>(null);
  const sectionRefs = useRef<Record<string, HTMLElement | null>>({});
  const pendingJumpKeyRef = useRef<string | null>(null);
  const tRef = useRef(t);
  const showToastRef = useRef(showToast);
  tRef.current = t;
  showToastRef.current = showToast;

  const hydrate = useCallback(
    (
      integrationList: IntegrationEntry[],
      list: ModuleConfigEntry[],
      preferredSection?: string | null,
    ) => {
      const nextDrafts: Record<string, unknown> = {};
      const nextSnaps: Record<string, string> = {};
      for (const mod of list) {
        const key = entryKey(mod);
        const draft = fieldValueToDraft(mod.root, mod.value);
        nextDrafts[key] = draft;
        nextSnaps[key] = JSON.stringify(draftToValue(mod.root, draft));
      }
      setIntegrations(integrationList);
      setIntegrationDrafts({});
      setIntegrationsIssues([]);
      setModules(list);
      setDrafts(nextDrafts);
      setSavedSnapshots(nextSnaps);
      setGlobalIssues([]);
      setSectionIssues({});

      if (preferredSection === 'integrations' && integrationList.length > 0) {
        pendingJumpKeyRef.current = INTEGRATIONS_SECTION_KEY;
      } else {
        const preferred = preferredSection
          ? list.find((m) => m.section === preferredSection)
          : undefined;
        pendingJumpKeyRef.current = preferred ? entryKey(preferred) : null;
      }
      const firstKey =
        integrationList.length > 0
          ? INTEGRATIONS_SECTION_KEY
          : list[0]
            ? entryKey(list[0])
            : null;
      setActiveKey(firstKey);
    },
    [],
  );

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const res = await sdk.rpc.call<{
        integrations?: unknown;
        modules?: ModuleConfigEntry[];
      }>({
        target: 'self',
        request: agentId ? { op: 'list_configs', agent_id: agentId } : { op: 'list_configs' },
      });
      if (!Array.isArray(res?.modules)) {
        throw new Error('config response missing `modules` array');
      }
      if (
        res.integrations !== undefined &&
        res.integrations !== null &&
        !Array.isArray(res.integrations)
      ) {
        throw new Error('config response `integrations` must be an array');
      }
      const nextIntegrations = (res.integrations ?? []) as IntegrationEntry[];
      hydrate(nextIntegrations, res.modules, initialSection);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setGlobalIssues([msg]);
      showToastRef.current(tRef.current('loadFailed', { error: msg }), 'error');
    } finally {
      setLoading(false);
    }
  }, [agentId, hydrate, initialSection, sdk]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const orderedSectionKeys = useMemo(() => {
    const keys: string[] = [];
    if (integrations.length > 0) {
      keys.push(INTEGRATIONS_SECTION_KEY);
    }
    for (const mod of modules) {
      keys.push(entryKey(mod));
    }
    return keys;
  }, [integrations.length, modules]);

  const syncActiveFromScroll = useCallback(() => {
    const next = computeActiveSectionKey(
      scrollContainerRef.current,
      orderedSectionKeys,
      sectionRefs.current,
    );
    setActiveKey((prev) => (prev === next ? prev : next));
  }, [orderedSectionKeys]);

  useEffect(() => {
    if (loading || orderedSectionKeys.length === 0) return;
    if (pendingJumpKeyRef.current) {
      const key = pendingJumpKeyRef.current;
      pendingJumpKeyRef.current = null;
      const el = sectionRefs.current[key];
      if (el && typeof el.scrollIntoView === 'function') {
        el.scrollIntoView({ block: 'start' });
      }
    }
    syncActiveFromScroll();
  }, [loading, orderedSectionKeys, syncActiveFromScroll]);

  useEffect(() => {
    if (loading || orderedSectionKeys.length === 0) return;
    window.addEventListener('resize', syncActiveFromScroll);
    const container = scrollContainerRef.current;
    let observer: ResizeObserver | undefined;
    if (container && typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(syncActiveFromScroll);
      observer.observe(container);
      if (container.firstElementChild) {
        observer.observe(container.firstElementChild);
      }
    }
    return () => {
      window.removeEventListener('resize', syncActiveFromScroll);
      observer?.disconnect();
    };
  }, [loading, orderedSectionKeys, syncActiveFromScroll]);

  const jumpToSection = useCallback(
    (key: string) => {
      const el = sectionRefs.current[key];
      if (el && typeof el.scrollIntoView === 'function') {
        el.scrollIntoView({ behavior: 'smooth', block: 'start' });
      }
      syncActiveFromScroll();
    },
    [syncActiveFromScroll],
  );

  const pendingIntegrationUpdates = useMemo<IntegrationUpdateWire[]>(() => {
    const updates: IntegrationUpdateWire[] = [];
    for (const entry of integrations) {
      const draft = integrationDrafts[entry.id];
      if (!draft) continue;
      const trimmed = draft.apiKey.trim();
      if (trimmed.length > 0) {
        updates.push({ action: 'set', id: entry.id, api_key: trimmed });
      } else if (draft.clear && entry.configured) {
        updates.push({ action: 'clear', id: entry.id });
      }
    }
    return updates;
  }, [integrationDrafts, integrations]);

  const integrationsDirty = pendingIntegrationUpdates.length > 0;

  const currentValues = useMemo(() => {
    const map: Record<string, unknown> = {};
    for (const mod of modules) {
      const key = entryKey(mod);
      map[key] = draftToValue(mod.root, drafts[key]);
    }
    return map;
  }, [drafts, modules]);

  const dirtyModules = useMemo(
    () =>
      modules.filter((mod) => {
        const key = entryKey(mod);
        return JSON.stringify(currentValues[key]) !== savedSnapshots[key];
      }),
    [currentValues, modules, savedSnapshots],
  );

  const dirtyKeys = useMemo(
    () => new Set(dirtyModules.map((mod) => entryKey(mod))),
    [dirtyModules],
  );

  const isDirty = integrationsDirty || dirtyModules.length > 0;

  const handleSave = useCallback(async () => {
    if (!isDirty || saving) return;
    const localErrors: Record<string, string[]> = {};
    let firstBadKey: string | null = null;
    let firstIssue: string | null = null;
    for (const mod of dirtyModules) {
      const key = entryKey(mod);
      const found = collectDraftIssues(mod.root, drafts[key]);
      if (found.length > 0) {
        localErrors[key] = found;
        if (!firstBadKey) {
          firstBadKey = key;
          firstIssue = found[0];
        }
      }
    }
    if (firstBadKey && firstIssue) {
      setSectionIssues(localErrors);
      jumpToSection(firstBadKey);
      showToast(firstIssue, 'error');
      return;
    }

    setSaving(true);
    const nextDraftUpdates: Record<string, unknown> = {};
    const nextSnapUpdates: Record<string, string> = {};
    const nextSectionIssues: Record<string, string[]> = {};
    const savedTitles: string[] = [];
    let firstFailedKey: string | null = null;
    let nextIntIssues: string[] = [];

    try {
      if (integrationsDirty) {
        try {
          const res = await sdk.rpc.call<IntegrationsSaveResponse>({
            target: 'self',
            request: {
              op: 'save_integrations',
              updates: pendingIntegrationUpdates,
            },
          });
          if (!res?.ok) {
            nextIntIssues =
              Array.isArray(res?.issues) && res.issues.length > 0
                ? res.issues
                : ['Validation failed'];
            firstFailedKey = INTEGRATIONS_SECTION_KEY;
          } else {
            if (Array.isArray(res.integrations)) {
              setIntegrations(res.integrations);
            }
            setIntegrationDrafts({});
            savedTitles.push(formatCjkSpacing(t('integrationsTitle')));
            onSaved?.('integrations');
          }
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          nextIntIssues = [msg];
          firstFailedKey = INTEGRATIONS_SECTION_KEY;
          showToast(t('saveFailed', { error: msg }), 'error');
        }
      }

      for (const mod of dirtyModules) {
        const key = entryKey(mod);
        const value = currentValues[key];
        try {
          const res = await sdk.rpc.call<ConfigApplyResponse>({
            target: 'self',
            request: agentId
              ? {
                  op: 'save_config',
                  module_id: mod.module_id,
                  agent_id: agentId,
                  value,
                }
              : {
                  op: 'save_config',
                  module_id: mod.module_id,
                  value,
                },
          });
          if (!res?.ok) {
            nextSectionIssues[key] =
              Array.isArray(res?.issues) && res.issues.length > 0
                ? res.issues
                : ['Validation failed'];
            if (!firstFailedKey) firstFailedKey = key;
            continue;
          }
          const savedVal = res.value ?? value;
          const freshDraft = fieldValueToDraft(mod.root, savedVal);
          nextDraftUpdates[key] = freshDraft;
          nextSnapUpdates[key] = JSON.stringify(draftToValue(mod.root, freshDraft));
          savedTitles.push(
            formatCjkSpacing(pickSchemaText(mod.title, mod.title_i18n, i18n.language)),
          );
          onSaved?.(mod.section);
        } catch (err) {
          const msg = err instanceof Error ? err.message : String(err);
          nextSectionIssues[key] = [msg];
          if (!firstFailedKey) firstFailedKey = key;
          showToast(t('saveFailed', { error: msg }), 'error');
        }
      }
      if (Object.keys(nextDraftUpdates).length > 0) {
        setDrafts((prev) => ({ ...prev, ...nextDraftUpdates }));
        setSavedSnapshots((prev) => ({ ...prev, ...nextSnapUpdates }));
      }
      setIntegrationsIssues(nextIntIssues);
      setSectionIssues(nextSectionIssues);
      if (firstFailedKey) {
        jumpToSection(firstFailedKey);
      } else if (savedTitles.length > 0) {
        showToast(
          formatCjkSpacing(t('savedModuleConfig', { name: savedTitles.join(' · ') })),
          'success',
        );
      }
    } finally {
      setSaving(false);
    }
  }, [
    agentId,
    currentValues,
    dirtyModules,
    drafts,
    i18n.language,
    integrationsDirty,
    isDirty,
    jumpToSection,
    onSaved,
    pendingIntegrationUpdates,
    saving,
    sdk,
    showToast,
    t,
  ]);

  const handleReload = useCallback(async () => {
    setLoading(true);
    try {
      const res = await sdk.rpc.call<{
        integrations?: unknown;
        modules?: ModuleConfigEntry[];
      }>({
        target: 'self',
        request: agentId ? { op: 'list_configs', agent_id: agentId } : { op: 'reload_configs' },
      });
      if (!Array.isArray(res?.modules)) {
        throw new Error('config reload response missing `modules` array');
      }
      if (
        res.integrations !== undefined &&
        res.integrations !== null &&
        !Array.isArray(res.integrations)
      ) {
        throw new Error('config reload response `integrations` must be an array');
      }
      const nextIntegrations = (res.integrations ?? []) as IntegrationEntry[];
      const activeSection =
        activeKey === INTEGRATIONS_SECTION_KEY
          ? 'integrations'
          : modules.find((m) => entryKey(m) === activeKey)?.section;
      hydrate(nextIntegrations, res.modules, activeSection);
      showToast(agentId ? t('reloadedAgentConfig') : t('reloadedModuleConfig'), 'info');
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setGlobalIssues([msg]);
      showToast(t('reloadFailed', { error: msg }), 'error');
    } finally {
      setLoading(false);
    }
  }, [activeKey, agentId, hydrate, modules, sdk, showToast, t]);

  const handleBack = useCallback(() => {
    if (onBack) {
      onBack();
    } else {
      void sdk.navigation.goBack?.();
    }
  }, [onBack, sdk]);

  const totalSections = orderedSectionKeys.length;
  const topTitle = agentId
    ? formatCjkSpacing(t('agentConfigTitle', { name: agentName?.trim() || agentId }))
    : totalSections === 1 && modules.length === 1 && integrations.length === 0
      ? formatCjkSpacing(
          pickSchemaText(modules[0].title, modules[0].title_i18n, i18n.language),
        )
      : t('moduleConfigTitle');

  const topAction = isDirty ? (
    <TopFab
      shape="round"
      label={saving ? t('saving') : t('save')}
      data-testid="top-fab-action"
      data-action-id="config:save"
      disabled={saving}
      className="text-primary"
      onClick={() => void handleSave()}
    >
      <Save size={18} strokeWidth={1.85} />
    </TopFab>
  ) : (
    <TopFab
      shape="round"
      label={t('bundlesRefresh')}
      data-testid="top-fab-action"
      data-action-id="config:reload"
      disabled={loading}
      onClick={() => void handleReload()}
    >
      <RefreshCw size={18} strokeWidth={1.75} />
    </TopFab>
  );

  const outlineItems = useMemo(() => {
    const currentActive = activeKey ?? orderedSectionKeys[0] ?? null;
    const items = [];
    if (integrations.length > 0) {
      items.push({
        key: INTEGRATIONS_SECTION_KEY,
        label: formatCjkSpacing(t('integrationsTitle')),
        active: currentActive === INTEGRATIONS_SECTION_KEY,
        dirty: integrationsDirty,
        dirtyLabel: t('unsavedChanges'),
        testId: 'config-toc-integrations',
        dirtyTestId: 'config-dirty-integrations',
        onSelect: () => jumpToSection(INTEGRATIONS_SECTION_KEY),
      });
    }
    for (const mod of modules) {
      const key = entryKey(mod);
      items.push({
        key,
        label: formatCjkSpacing(pickSchemaText(mod.title, mod.title_i18n, i18n.language)),
        active: currentActive === key,
        dirty: dirtyKeys.has(key),
        dirtyLabel: t('unsavedChanges'),
        testId: `config-toc-${mod.section}`,
        dirtyTestId: `config-dirty-${mod.section}`,
        onSelect: () => jumpToSection(key),
      });
    }
    return items;
  }, [
    activeKey,
    dirtyKeys,
    i18n.language,
    integrations.length,
    integrationsDirty,
    jumpToSection,
    modules,
    orderedSectionKeys,
    t,
  ]);

  const scrollMarginTop = `calc(${CHROME_TOP_EXPR} + 12px)`;

  return (
    <div
      data-testid="module-config-screen"
      data-config-scope={agentId ? 'agent' : 'workspace'}
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div
        ref={scrollContainerRef}
        onScroll={syncActiveFromScroll}
        data-testid="config-scroll-viewport"
        className="flex-1 overflow-y-auto"
      >
        <SafeArea
          minimum={{
            top: CHROME_TOP_EXPR,
            left: 16,
            right: 16,
            bottom: 32,
          }}
          bottomInset="keyboard"
        >
          <div
            className={cn(
              'mx-auto flex w-full flex-col gap-6 pt-2',
              totalSections > 1
                ? 'max-w-4xl md:flex-row md:items-start md:gap-8'
                : 'max-w-2xl',
            )}
          >
            {!loading && totalSections > 1 && (
              <GlassOutlineNav
                ariaLabel={topTitle}
                testId="config-toc"
                stickyTop={`calc(${CHROME_TOP_EXPR} + 8px)`}
                className="md:sticky md:w-44 md:shrink-0"
                items={outlineItems}
              />
            )}

            <div className="flex min-w-0 flex-1 flex-col gap-5">
              <IssueBanner issues={globalIssues} />

              {loading ? (
                <div className="flex items-center justify-center gap-2.5 py-12 text-sm text-muted-foreground">
                  <ProgressRing size={20} />
                  <span>{t('loadingModuleConfig')}</span>
                </div>
              ) : totalSections === 0 ? (
                <GlassSection>
                  <GlassSectionEmpty>
                    {agentId ? t('noAgentConfigurableModules') : t('noConfigurableModules')}
                  </GlassSectionEmpty>
                </GlassSection>
              ) : (
                <>
                  {integrations.length > 0 && (
                    <OfficialIntegrationsSection
                      integrations={integrations}
                      drafts={integrationDrafts}
                      onChangeDraft={(id, next) => {
                        setIntegrationDrafts((prev) => ({ ...prev, [id]: next }));
                        if (integrationsIssues.length > 0) {
                          setIntegrationsIssues([]);
                        }
                      }}
                      dirty={integrationsDirty}
                      banner={
                        integrationsIssues.length > 0 ? (
                          <IssueBanner issues={integrationsIssues} />
                        ) : undefined
                      }
                      sectionRef={(el) => {
                        sectionRefs.current[INTEGRATIONS_SECTION_KEY] = el;
                      }}
                      scrollMarginTop={scrollMarginTop}
                    />
                  )}

                  {modules.map((mod) => {
                    const key = entryKey(mod);
                    const dirty = dirtyKeys.has(key);
                    const modIssues = sectionIssues[key] ?? [];
                    const title = formatCjkSpacing(
                      pickSchemaText(mod.title, mod.title_i18n, i18n.language),
                    );
                    const description = mod.description
                      ? formatCjkSpacing(
                          pickSchemaText(mod.description, mod.description_i18n, i18n.language),
                        )
                      : undefined;
                    const dirtyBadge = dirty ? (
                      <span className="rounded-full bg-primary/12 px-2 py-0.5 text-[11px] font-medium text-primary">
                        {t('unsavedChanges')}
                      </span>
                    ) : undefined;
                    const banner =
                      modIssues.length > 0 ? <IssueBanner issues={modIssues} /> : undefined;
                    const onChangeDraft = (nextDraft: unknown) => {
                      setDrafts((prev) => ({ ...prev, [key]: nextDraft }));
                      setSectionIssues((prev) => {
                        if (!(key in prev)) return prev;
                        const next = { ...prev };
                        delete next[key];
                        return next;
                      });
                    };
                    const setSectionRef = (el: HTMLElement | null) => {
                      sectionRefs.current[key] = el;
                    };

                    if (mod.root.kind === 'named_map') {
                      return (
                        <ConfigSchemaForm
                          key={key}
                          node={mod.root}
                          value={drafts[key]}
                          onChange={onChangeDraft}
                          language={i18n.language}
                          sectionMeta={{
                            title,
                            description,
                            badge: dirtyBadge,
                            banner,
                            testId: `config-section-${mod.section}`,
                            sectionRef: setSectionRef,
                            scrollMarginTop,
                          }}
                        />
                      );
                    }

                    return (
                      <GlassSection
                        key={key}
                        ref={setSectionRef}
                        data-testid={`config-section-${mod.section}`}
                        style={{ scrollMarginTop }}
                      >
                        <GlassSectionHeader
                          title={title}
                          badge={dirtyBadge}
                          description={description}
                        />
                        {banner && <div className="px-4 py-3">{banner}</div>}
                        <div className="px-4 py-4">
                          <ConfigSchemaForm
                            node={mod.root}
                            value={drafts[key]}
                            onChange={onChangeDraft}
                            language={i18n.language}
                          />
                        </div>
                      </GlassSection>
                    );
                  })}
                </>
              )}
            </div>
          </div>
        </SafeArea>
      </div>

      <L2TopBar
        title={topTitle}
        onBack={handleBack}
        backLabel={t('back')}
        right={topAction}
      />
    </div>
  );
}
