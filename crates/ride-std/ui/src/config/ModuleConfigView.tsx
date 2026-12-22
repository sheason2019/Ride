import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { AlertCircle, RefreshCw, Save } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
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
  collectDraftIssues,
  draftToValue,
  fieldValueToDraft,
  pickSchemaText,
  type ConfigApplyResponse,
  type ModuleConfigEntry,
} from './schemaTypes';

export interface ModuleConfigViewProps {
  sdk: RideModuleSdk;
  initialSection?: string | null;
  onBack?: () => void;
  onSaved?: (section: string) => void;
}

const CHROME_TOP_EXPR = 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))';

function entryKey(mod: ModuleConfigEntry): string {
  return `${mod.module_id}:${mod.section}`;
}

function IssueBanner({ issues }: { issues: string[] }) {
  if (issues.length === 0) return null;
  return (
    <div
      role="alert"
      data-testid="config-issues-banner"
      className="glass-mosaic-rose flex flex-col gap-1 rounded-2xl px-4 py-3 text-xs text-destructive"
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
  initialSection,
  onBack,
  onSaved,
}: ModuleConfigViewProps) {
  const { t, i18n } = useTranslation();
  const { showToast } = useToast();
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

  const hydrate = useCallback(
    (list: ModuleConfigEntry[], preferredSection?: string | null) => {
      const nextDrafts: Record<string, unknown> = {};
      const nextSnaps: Record<string, string> = {};
      for (const mod of list) {
        const key = entryKey(mod);
        const draft = fieldValueToDraft(mod.root, mod.value);
        nextDrafts[key] = draft;
        nextSnaps[key] = JSON.stringify(draftToValue(mod.root, draft));
      }
      setModules(list);
      setDrafts(nextDrafts);
      setSavedSnapshots(nextSnaps);
      setGlobalIssues([]);
      setSectionIssues({});
      const preferred = preferredSection
        ? list.find((m) => m.section === preferredSection)
        : undefined;
      if (preferred) {
        const key = entryKey(preferred);
        setActiveKey(key);
        pendingJumpKeyRef.current = key;
      } else {
        setActiveKey((prev) => {
          if (prev && list.some((m) => entryKey(m) === prev)) return prev;
          return list[0] ? entryKey(list[0]) : null;
        });
      }
    },
    [],
  );

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const res = await sdk.rpc.call<{ modules?: ModuleConfigEntry[] }>({
        target: 'self',
        request: { op: 'list_configs' },
      });
      if (!Array.isArray(res?.modules)) {
        throw new Error('config response missing `modules` array');
      }
      hydrate(res.modules, initialSection);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setGlobalIssues([msg]);
      showToast(t('loadFailed', { error: msg }), 'error');
    } finally {
      setLoading(false);
    }
  }, [hydrate, initialSection, sdk, showToast, t]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  useEffect(() => {
    if (loading || modules.length === 0 || !pendingJumpKeyRef.current) return;
    const key = pendingJumpKeyRef.current;
    pendingJumpKeyRef.current = null;
    const el = sectionRefs.current[key];
    if (el && typeof el.scrollIntoView === 'function') {
      el.scrollIntoView({ block: 'start' });
    }
  }, [loading, modules]);

  const jumpToSection = useCallback((key: string) => {
    setActiveKey(key);
    const el = sectionRefs.current[key];
    if (el && typeof el.scrollIntoView === 'function') {
      el.scrollIntoView({ behavior: 'smooth', block: 'start' });
    }
  }, []);

  const handleScroll = useCallback(() => {
    const container = scrollContainerRef.current;
    if (!container || modules.length === 0) return;
    const threshold = container.getBoundingClientRect().top + 112;
    let current = entryKey(modules[0]);
    for (const mod of modules) {
      const key = entryKey(mod);
      const el = sectionRefs.current[key];
      if (!el) continue;
      if (el.getBoundingClientRect().top <= threshold) {
        current = key;
      }
    }
    setActiveKey((prev) => (prev === current ? prev : current));
  }, [modules]);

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

  const isDirty = dirtyModules.length > 0;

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

    try {
      for (const mod of dirtyModules) {
        const key = entryKey(mod);
        const value = currentValues[key];
        try {
          const res = await sdk.rpc.call<ConfigApplyResponse>({
            target: 'self',
            request: {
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
          savedTitles.push(pickSchemaText(mod.title, mod.title_i18n, i18n.language));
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
      setSectionIssues(nextSectionIssues);
      if (firstFailedKey) {
        jumpToSection(firstFailedKey);
      } else if (savedTitles.length > 0) {
        showToast(t('savedModuleConfig', { name: savedTitles.join(' · ') }), 'success');
      }
    } finally {
      setSaving(false);
    }
  }, [
    currentValues,
    dirtyModules,
    drafts,
    i18n.language,
    isDirty,
    jumpToSection,
    onSaved,
    saving,
    sdk,
    showToast,
    t,
  ]);

  const handleReload = useCallback(async () => {
    setLoading(true);
    try {
      const res = await sdk.rpc.call<{ modules?: ModuleConfigEntry[] }>({
        target: 'self',
        request: { op: 'reload_configs' },
      });
      if (!Array.isArray(res?.modules)) {
        throw new Error('config reload response missing `modules` array');
      }
      const activeSection = modules.find((m) => entryKey(m) === activeKey)?.section;
      hydrate(res.modules, activeSection);
      showToast(t('reloadedModuleConfig'), 'info');
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setGlobalIssues([msg]);
      showToast(t('reloadFailed', { error: msg }), 'error');
    } finally {
      setLoading(false);
    }
  }, [activeKey, hydrate, modules, sdk, showToast, t]);

  const handleBack = useCallback(() => {
    if (onBack) {
      onBack();
    } else {
      void sdk.navigation.goBack?.();
    }
  }, [onBack, sdk]);

  const topTitle =
    modules.length === 1
      ? pickSchemaText(modules[0].title, modules[0].title_i18n, i18n.language)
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

  return (
    <div
      data-testid="module-config-screen"
      className="relative flex h-full min-h-0 flex-1 flex-col min-w-0 overflow-hidden"
    >
      <div
        ref={scrollContainerRef}
        onScroll={handleScroll}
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
              modules.length > 1 ? 'max-w-4xl md:flex-row md:items-start md:gap-8' : 'max-w-2xl',
            )}
          >
            {!loading && modules.length > 1 && (
              <nav
                aria-label={t('moduleConfigTitle')}
                data-testid="config-toc"
                className="glass-pane-mosaic flex flex-col gap-1 rounded-2xl p-2 md:sticky md:w-52 md:shrink-0"
                style={{ top: `calc(${CHROME_TOP_EXPR} + 8px)` }}
              >
                {modules.map((mod) => {
                  const key = entryKey(mod);
                  const active = (activeKey ?? entryKey(modules[0])) === key;
                  const dirty = dirtyKeys.has(key);
                  return (
                    <button
                      key={key}
                      type="button"
                      data-testid={`config-toc-${mod.section}`}
                      aria-current={active ? 'location' : undefined}
                      onClick={() => jumpToSection(key)}
                      className={cn(
                        'flex w-full items-center justify-between gap-2 rounded-xl px-3 py-2 text-left text-sm transition-colors',
                        active
                          ? 'bg-primary/12 font-medium text-primary'
                          : 'text-muted-foreground hover:bg-foreground/5 hover:text-foreground',
                      )}
                    >
                      <span className="min-w-0 truncate">
                        {pickSchemaText(mod.title, mod.title_i18n, i18n.language)}
                      </span>
                      {dirty && (
                        <span
                          data-testid={`config-dirty-${mod.section}`}
                          aria-label={t('unsavedChanges')}
                          className="h-2 w-2 shrink-0 rounded-full bg-primary"
                        />
                      )}
                    </button>
                  );
                })}
              </nav>
            )}

            <div className="flex min-w-0 flex-1 flex-col gap-8">
              <IssueBanner issues={globalIssues} />

              {loading ? (
                <div className="flex items-center justify-center gap-2.5 py-12 text-sm text-muted-foreground">
                  <ProgressRing size={20} />
                  <span>{t('loadingModuleConfig')}</span>
                </div>
              ) : modules.length === 0 ? (
                <div className="glass-pane-mosaic rounded-2xl px-6 py-10 text-center text-sm text-muted-foreground">
                  {t('noConfigurableModules')}
                </div>
              ) : (
                modules.map((mod, index) => {
                  const key = entryKey(mod);
                  const dirty = dirtyKeys.has(key);
                  const modIssues = sectionIssues[key] ?? [];
                  return (
                    <section
                      key={key}
                      ref={(el) => {
                        sectionRefs.current[key] = el;
                      }}
                      data-testid={`config-section-${mod.section}`}
                      style={{ scrollMarginTop: `calc(${CHROME_TOP_EXPR} + 12px)` }}
                      className={cn(
                        'flex flex-col gap-3.5',
                        index > 0 && 'border-t border-glass-lead-line-subtle pt-6',
                      )}
                    >
                      {(modules.length > 1 || dirty || mod.description) && (
                        <div className="flex flex-col gap-1 px-1">
                          {(modules.length > 1 || dirty) && (
                            <div className="flex items-center gap-2">
                              {modules.length > 1 && (
                                <h2 className="m-0 text-base font-semibold tracking-tight text-foreground">
                                  {pickSchemaText(mod.title, mod.title_i18n, i18n.language)}
                                </h2>
                              )}
                              {dirty && (
                                <span className="rounded-full bg-primary/12 px-2 py-0.5 text-[11px] font-medium text-primary">
                                  {t('unsavedChanges')}
                                </span>
                              )}
                            </div>
                          )}
                          {mod.description && (
                            <p className="m-0 text-sm text-muted-foreground">
                              {pickSchemaText(
                                mod.description,
                                mod.description_i18n,
                                i18n.language,
                              )}
                            </p>
                          )}
                        </div>
                      )}

                      <IssueBanner issues={modIssues} />

                      <ConfigSchemaForm
                        node={mod.root}
                        value={drafts[key]}
                        onChange={(nextDraft) => {
                          setDrafts((prev) => ({ ...prev, [key]: nextDraft }));
                          setSectionIssues((prev) => {
                            if (!(key in prev)) return prev;
                            const next = { ...prev };
                            delete next[key];
                            return next;
                          });
                        }}
                        language={i18n.language}
                      />
                    </section>
                  );
                })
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
