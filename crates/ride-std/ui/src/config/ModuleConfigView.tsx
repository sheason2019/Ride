import { useCallback, useEffect, useMemo, useState } from 'react';
import { AlertCircle, RefreshCw, Save } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Chip,
  PageTransition,
  ProgressRing,
  SafeArea,
  TopFab,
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
  const [issues, setIssues] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);

  const entryKey = (m: ModuleConfigEntry) => `${m.module_id}:${m.section}`;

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
      setIssues([]);
      setActiveKey((prev) => {
        if (preferredSection) {
          const hit = list.find((m) => m.section === preferredSection);
          if (hit) return entryKey(hit);
        }
        if (prev && list.some((m) => entryKey(m) === prev)) return prev;
        return list[0] ? entryKey(list[0]) : null;
      });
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
      setIssues([msg]);
      showToast(t('loadFailed', { error: msg }), 'error');
    } finally {
      setLoading(false);
    }
  }, [hydrate, initialSection, sdk, showToast, t]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const activeModule = useMemo(
    () => modules.find((m) => entryKey(m) === activeKey) ?? modules[0] ?? null,
    [activeKey, modules],
  );

  const activeValue = useMemo(() => {
    if (!activeModule) return null;
    return draftToValue(activeModule.root, drafts[entryKey(activeModule)]);
  }, [activeModule, drafts]);

  const isDirty = useMemo(() => {
    if (!activeModule) return false;
    const key = entryKey(activeModule);
    return JSON.stringify(activeValue) !== savedSnapshots[key];
  }, [activeModule, activeValue, savedSnapshots]);

  const handleSave = useCallback(async () => {
    if (!activeModule || saving) return;
    const key = entryKey(activeModule);
    const localIssues = collectDraftIssues(activeModule.root, drafts[key]);
    if (localIssues.length > 0) {
      setIssues(localIssues);
      showToast(localIssues[0], 'error');
      return;
    }
    setSaving(true);
    try {
      const res = await sdk.rpc.call<ConfigApplyResponse>({
        target: 'self',
        request: {
          op: 'save_config',
          module_id: activeModule.module_id,
          value: activeValue,
        },
      });
      if (!res?.ok) {
        setIssues(Array.isArray(res?.issues) ? res.issues : ['Validation failed']);
        return;
      }
      const savedVal = res.value ?? activeValue;
      const freshDraft = fieldValueToDraft(activeModule.root, savedVal);
      setDrafts((prev) => ({ ...prev, [key]: freshDraft }));
      setSavedSnapshots((prev) => ({
        ...prev,
        [key]: JSON.stringify(draftToValue(activeModule.root, freshDraft)),
      }));
      setIssues([]);
      const title = pickSchemaText(activeModule.title, activeModule.title_i18n, i18n.language);
      showToast(t('savedModuleConfig', { name: title }), 'success');
      onSaved?.(activeModule.section);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setIssues([msg]);
      showToast(t('saveFailed', { error: msg }), 'error');
    } finally {
      setSaving(false);
    }
  }, [activeModule, activeValue, drafts, i18n.language, onSaved, saving, sdk, showToast, t]);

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
      hydrate(res.modules, activeModule?.section);
      showToast(t('reloadedModuleConfig'), 'info');
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      setIssues([msg]);
      showToast(t('reloadFailed', { error: msg }), 'error');
    } finally {
      setLoading(false);
    }
  }, [activeModule?.section, hydrate, sdk, showToast, t]);

  const handleBack = useCallback(() => {
    if (onBack) {
      onBack();
    } else {
      void sdk.navigation.goBack?.();
    }
  }, [onBack, sdk]);

  const activeTitle = activeModule
    ? pickSchemaText(activeModule.title, activeModule.title_i18n, i18n.language)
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
      <SafeArea
        minimum={{ top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }}
        bottomInset="keyboard"
        className="flex-1 overflow-y-auto px-4 pb-8"
      >
        <PageTransition transitionKey={activeModule ? entryKey(activeModule) : 'empty'}>
          <div className="mx-auto flex w-full max-w-2xl flex-col gap-4 pt-2">
            {modules.length > 1 && (
              <div
                role="tablist"
                aria-label={t('moduleConfigTitle')}
                className="flex flex-wrap gap-2"
              >
                {modules.map((mod) => {
                  const key = entryKey(mod);
                  const selected = activeModule ? entryKey(activeModule) === key : false;
                  return (
                    <Chip
                      key={key}
                      role="tab"
                      aria-selected={selected}
                      variant="filter"
                      selected={selected}
                      data-testid={`config-tab-${mod.section}`}
                      onClick={() => {
                        setActiveKey(key);
                        setIssues([]);
                      }}
                    >
                      {pickSchemaText(mod.title, mod.title_i18n, i18n.language)}
                    </Chip>
                  );
                })}
              </div>
            )}

            {issues.length > 0 && (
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
            )}

            {loading ? (
              <div className="flex items-center justify-center gap-2.5 py-12 text-sm text-muted-foreground">
                <ProgressRing size={20} />
                <span>{t('loadingModuleConfig')}</span>
              </div>
            ) : !activeModule ? (
              <div className="glass-pane-mosaic rounded-2xl px-6 py-10 text-center text-sm text-muted-foreground">
                {t('noConfigurableModules')}
              </div>
            ) : (
              <div className="flex flex-col gap-3.5">
                {activeModule.description && (
                  <p className="m-0 px-1 text-sm text-muted-foreground">
                    {pickSchemaText(
                      activeModule.description,
                      activeModule.description_i18n,
                      i18n.language,
                    )}
                  </p>
                )}
                <ConfigSchemaForm
                  node={activeModule.root}
                  value={drafts[entryKey(activeModule)]}
                  onChange={(nextDraft) => {
                    const key = entryKey(activeModule);
                    setDrafts((prev) => ({ ...prev, [key]: nextDraft }));
                  }}
                  language={i18n.language}
                />
              </div>
            )}
          </div>
        </PageTransition>
      </SafeArea>

      <L2TopBar
        title={activeTitle}
        onBack={handleBack}
        backLabel={t('back')}
        right={topAction}
      />
    </div>
  );
}
