import { useCallback, useEffect, useState } from 'react';
import {
  AlertCircle,
  ChevronDown,
  Download,
  Eye,
  EyeOff,
  Plus,
  RefreshCw,
  Save,
  Trash2,
  Upload,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Badge,
  Button,
  Chip,
  Dialog,
  IconButton,
  PageTransition,
  ProgressRing,
  SafeArea,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  TextField,
  Textarea,
  TopFab,
  cn,
  useToast,
} from '@ride/ui';
import type { RideModuleSdk } from '@ride/sdk';
import { L2TopBar } from '../shared/L2TopBar';
import type {
  ConfigDocument,
  ConfigModelSpec,
  ConfigProviderSpec,
  ModelView,
} from '../shared/types';

interface ModelDraft {
  idKey: string;
  name: string;
  id: string;
  contextLength: string;
  maxOutputTokens: string;
  input: string[];
  efforts: string[];
}

interface ProviderDraft {
  idKey: string;
  name: string;
  apiType: string;
  authHeader: string;
  baseUrl: string;
  apiKey: string;
  models: ModelDraft[];
}

interface MetaReply {
  efforts: string[];
  api_types: string[];
  default_api_type: string;
}

const PROVIDER_TARGET = 'self';

function toDrafts(doc: ConfigDocument, defaultApiType: string): ProviderDraft[] {
  const providers = doc.providers ?? {};
  return Object.entries(providers).map(([name, spec], pIdx) => ({
    idKey: `p-${pIdx}-${name}`,
    name,
    apiType: spec.apiType || defaultApiType,
    authHeader: spec.authHeader || '',
    baseUrl: spec.base_url || '',
    apiKey: spec.api_key || '',
    models: Object.entries(spec.models ?? {}).map(([mName, mSpec], mIdx) => ({
      idKey: `m-${pIdx}-${mIdx}-${mName}`,
      name: mName,
      id: mSpec.id || '',
      contextLength: mSpec.context_length ? String(mSpec.context_length) : '',
      maxOutputTokens: mSpec.max_output_tokens ? String(mSpec.max_output_tokens) : '',
      input: Array.isArray(mSpec.input) ? mSpec.input : [],
      efforts: Array.isArray(mSpec.effort) ? mSpec.effort : [],
    })),
  }));
}

function providersSnapshot(providers: ProviderDraft[]): string {
  return JSON.stringify(
    providers.map((p) => ({
      name: p.name,
      apiType: p.apiType,
      authHeader: p.authHeader,
      baseUrl: p.baseUrl,
      apiKey: p.apiKey,
      models: p.models.map((m) => ({
        name: m.name,
        id: m.id,
        contextLength: m.contextLength,
        maxOutputTokens: m.maxOutputTokens,
        input: m.input,
        efforts: m.efforts,
      })),
    })),
  );
}

function isEmbeddedScope(scope: string | undefined): boolean {
  return scope === 'settings' || Boolean(scope?.startsWith('slot-'));
}

export function validateProviderDrafts(
  providers: ProviderDraft[],
  t: (k: string, opts?: Record<string, unknown>) => string,
): string | null {
  const seenProviders = new Set<string>();
  for (const p of providers) {
    const pName = p.name.trim();
    if (!pName) return t('providerNameRequired');
    if (seenProviders.has(pName)) return t('providerNameDuplicate', { name: pName });
    seenProviders.add(pName);
    if (!p.baseUrl.trim()) return t('providerBaseUrlRequired', { name: pName });

    const seenModels = new Set<string>();
    for (const m of p.models) {
      const mName = m.name.trim();
      if (!mName) return t('modelNameRequired', { provider: pName });
      if (seenModels.has(mName)) return t('modelNameDuplicate', { name: mName });
      seenModels.add(mName);
      for (const [val, field] of [
        [m.contextLength.trim(), t('contextWindowField', { name: mName })],
        [m.maxOutputTokens.trim(), t('maxOutputField', { name: mName })],
      ] as const) {
        if (!val) continue;
        const parsed = Number(val);
        if (!Number.isInteger(parsed)) {
          return t('invalidPositiveInteger', { field, value: val });
        }
        if (parsed <= 0) {
          return t('invalidGreaterThanZero', { field });
        }
      }
    }
  }
  return null;
}

export function ModelsApp({ sdk }: { sdk: RideModuleSdk }) {
  const { t } = useTranslation();
  const { showToast } = useToast();

  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [issues, setIssues] = useState<string[]>([]);
  const [apiTypes, setApiTypes] = useState<string[]>([
    'openai_chat_complete',
    'openai_responses',
    'anthropic_messages',
  ]);
  const [defaultApiType, setDefaultApiType] = useState('openai_chat_complete');
  const [effortChoices, setEffortChoices] = useState<string[]>([
    'low',
    'medium',
    'high',
    'xhigh',
    'max',
  ]);
  const [rawDoc, setRawDoc] = useState<ConfigDocument>({});
  const [providers, setProviders] = useState<ProviderDraft[]>([]);
  const [savedSnapshot, setSavedSnapshot] = useState<string | null>(null);
  const [scope, setScope] = useState<string | undefined>(undefined);

  const dirty = savedSnapshot !== null && providersSnapshot(providers) !== savedSnapshot;
  const embedded = isEmbeddedScope(scope);
  const useTopBarFab = !embedded;
  const [expandedModels, setExpandedModels] = useState<Record<string, boolean>>({});
  const [revealedKeys, setRevealedKeys] = useState<Record<string, boolean>>({});

  const [exportText, setExportText] = useState<string | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState('');
  const [importIssues, setImportIssues] = useState<string[]>([]);

  const updateProvider = (pIdx: number, updater: (p: ProviderDraft) => ProviderDraft) => {
    setProviders((prev) => prev.map((item, i) => (i === pIdx ? updater(item) : item)));
  };

  const updateModel = (pIdx: number, mIdx: number, updater: (m: ModelDraft) => ModelDraft) => {
    updateProvider(pIdx, (pItem) => ({
      ...pItem,
      models: pItem.models.map((mItem, mi) => (mi === mIdx ? updater(mItem) : mItem)),
    }));
  };

  const httpSelf = useCallback(
    async <Res = unknown,>(
      method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE',
      path: string,
      body?: unknown,
    ): Promise<Res> => {
      const reply = await sdk.ext.http<Res & { error?: string }>({
        target: PROVIDER_TARGET,
        method,
        path,
        body,
      });
      if (reply.status >= 400) {
        throw new Error(reply.body?.error || `HTTP ${reply.status}`);
      }
      return reply.body;
    },
    [sdk],
  );

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [meta, cfg] = await Promise.all([
        httpSelf<MetaReply>('GET', '/meta'),
        httpSelf<ConfigDocument>('GET', '/config'),
      ]);
      if (Array.isArray(meta?.api_types)) setApiTypes(meta.api_types);
      const fallbackDefault = meta?.default_api_type || 'openai_chat_complete';
      setDefaultApiType(fallbackDefault);
      if (Array.isArray(meta?.efforts)) setEffortChoices(meta.efforts);
      const doc = cfg ?? {};
      const drafts = toDrafts(doc, fallbackDefault);
      setRawDoc(doc);
      setProviders(drafts);
      setSavedSnapshot(providersSnapshot(drafts));
      const issueRes = await httpSelf<{ issues?: string[] }>('POST', '/config/issues', doc).catch(
        () => ({ issues: [] }),
      );
      setIssues(issueRes.issues ?? []);
    } catch (err) {
      setError(t('loadFailed', { error: err instanceof Error ? err.message : String(err) }));
    } finally {
      setLoading(false);
    }
  }, [httpSelf, t]);

  useEffect(() => {
    void load();
  }, [load]);

  const buildConfigPayload = (): ConfigDocument => {
    const providerMap: Record<string, ConfigProviderSpec> = {};
    for (const p of providers) {
      const modelsMap: Record<string, ConfigModelSpec> = {};
      for (const m of p.models) {
        const spec: ConfigModelSpec = {};
        if (m.id.trim()) spec.id = m.id.trim();
        if (m.contextLength.trim()) spec.context_length = Number(m.contextLength.trim());
        if (m.maxOutputTokens.trim()) spec.max_output_tokens = Number(m.maxOutputTokens.trim());
        if (m.input.length > 0) spec.input = m.input;
        if (m.efforts.length > 0) spec.effort = m.efforts;
        modelsMap[m.name.trim()] = spec;
      }
      providerMap[p.name.trim()] = {
        apiType: p.apiType,
        ...(p.authHeader.trim() ? { authHeader: p.authHeader.trim() } : {}),
        base_url: p.baseUrl.trim(),
        ...(p.apiKey.trim() ? { api_key: p.apiKey.trim() } : {}),
        models: modelsMap,
      };
    }
    return {
      ...rawDoc,
      providers: providerMap,
    };
  };

  const addProvider = useCallback(() => {
    const providerKey = `p-${Date.now()}`;
    const modelKey = `m-${Date.now()}`;
    setExpandedModels((prev) => ({ ...prev, [modelKey]: true }));
    setProviders((prev) => [
      ...prev,
      {
        idKey: providerKey,
        name: '',
        apiType: defaultApiType,
        authHeader: '',
        baseUrl: '',
        apiKey: '',
        models: [
          {
            idKey: modelKey,
            name: '',
            id: '',
            contextLength: '',
            maxOutputTokens: '',
            input: ['text'],
            efforts: [],
          },
        ],
      },
    ]);
  }, [defaultApiType]);

  const handleSave = async () => {
    if (saving) return;
    const validationErr = validateProviderDrafts(providers, t);
    if (validationErr) {
      setError(validationErr);
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const nextDoc = buildConfigPayload();
      const issueRes = await httpSelf<{ issues?: string[] }>(
        'POST',
        '/config/issues',
        nextDoc,
      ).catch(() => ({ issues: [] }));
      const foundIssues = issueRes.issues ?? [];
      setIssues(foundIssues);
      if (foundIssues.length > 0) {
        setError(foundIssues.join('; '));
        return;
      }
      const saved = await httpSelf<{ models?: ModelView[] }>('PUT', '/config', nextDoc);
      const savedModels = saved.models ?? [];
      showToast(
        t('savedConfig', {
          summary: t('manyModelsNamed', {
            count: savedModels.length,
            names: savedModels.map((m) => m.name).join(', '),
          }),
        }),
        'success',
      );
      await load();
    } catch (err) {
      setError(t('saveFailed', { error: err instanceof Error ? err.message : String(err) }));
    } finally {
      setSaving(false);
    }
  };

  const handleReload = async () => {
    try {
      const reply = await httpSelf<{ summary: string }>('POST', '/config/reload');
      showToast(t('reloadedConfig', { summary: reply.summary }), 'success');
      await load();
    } catch (err) {
      showToast(
        t('reloadFailed', { error: err instanceof Error ? err.message : String(err) }),
        'error',
      );
    }
  };

  const handleExport = async () => {
    try {
      const reply = await httpSelf<{ raw: string }>('GET', '/config/export');
      if (reply.raw !== undefined) {
        setExportText(reply.raw);
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : String(err), 'error');
    }
  };

  const handleValidateImport = async (raw: string) => {
    setImportText(raw);
    if (!raw.trim()) {
      setImportIssues([]);
      return;
    }
    try {
      const parsed = JSON.parse(raw) as ConfigDocument;
      const res = await httpSelf<{ issues?: string[] }>('POST', '/config/issues', parsed);
      setImportIssues(res.issues ?? []);
    } catch (err) {
      setImportIssues([err instanceof Error ? err.message : String(err)]);
    }
  };

  const handleConfirmImport = async () => {
    try {
      await httpSelf('POST', '/config/import', { raw: importText });
      setImportOpen(false);
      setImportText('');
      showToast(t('importDone'), 'success');
      await load();
    } catch (err) {
      setImportIssues([err instanceof Error ? err.message : String(err)]);
    }
  };

  useEffect(() => {
    let alive = true;
    sdk.context
      ?.get?.()
      .then((ctx) => {
        if (alive) setScope(ctx.scope);
      })
      .catch(() => {});
    const unsubscribe = sdk.context?.subscribe?.((ctx) => {
      if (alive) setScope(ctx.scope);
    });
    return () => {
      alive = false;
      unsubscribe?.();
    };
  }, [sdk]);

  if (loading) {
    return (
      <SafeArea
        bottomInset="keyboard"
        minimum={
          useTopBarFab
            ? { top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }
            : undefined
        }
        className="flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
      >
        {useTopBarFab && (
          <L2TopBar
            onBack={() => void sdk.navigation.goBack()}
            backLabel={t('back')}
            title={t('models')}
          />
        )}
        <div className="flex items-center gap-2 p-6 text-sm text-muted-foreground">
          <ProgressRing size={18} />
          <span>{t('loadingModelConfig')}</span>
        </div>
      </SafeArea>
    );
  }

  const totalModels = providers.reduce((sum, p) => sum + p.models.length, 0);

  return (
    <SafeArea
      bottomInset="keyboard"
      minimum={
        useTopBarFab
          ? { top: 'calc(var(--ride-chrome-top, 72px) + var(--inset-top, 0px))' }
          : undefined
      }
      className="flex h-full min-h-0 min-w-0 flex-col overflow-hidden"
    >
      {useTopBarFab && (
        <L2TopBar
          onBack={() => void sdk.navigation.goBack()}
          backLabel={t('back')}
          title={t('models')}
          right={
            <TopFab
              shape="round"
              label={dirty ? t('save') : t('addProvider')}
              data-testid="top-fab-action"
              data-action-id={dirty ? 'models:save' : 'models:add-provider'}
              disabled={saving}
              onClick={() => (dirty ? void handleSave() : addProvider())}
            >
              {dirty ? <Save size={20} strokeWidth={1.75} /> : <Plus size={20} strokeWidth={1.75} />}
            </TopFab>
          }
        />
      )}
      <div
        data-testid="settings-models-tab"
        className={
          embedded
            ? 'min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-4 pt-2 pb-8'
            : 'min-h-0 min-w-0 flex-1 overflow-x-hidden overflow-y-auto px-5 pt-4 pb-16 sm:px-8 sm:pt-6'
        }
      >
        <div className="mx-auto flex w-full max-w-[680px] flex-col gap-4">
          <div className="flex min-w-0 flex-wrap items-center justify-between gap-2 px-1">
            {useTopBarFab ? (
              <span className="font-mono text-xs text-muted-foreground tabular-nums">
                {t('providersSummary', { providers: providers.length, models: totalModels })}
              </span>
            ) : (
              <div>
                <div className="text-sm font-medium text-foreground">{t('models')}</div>
                <div className="text-xs text-muted-foreground">{t('modelsDescription')}</div>
              </div>
            )}
            <div className="flex shrink-0 flex-wrap items-center gap-1.5">
              <Button
                variant="tonal"
                size="sm"
                onClick={() => void handleExport()}
                data-testid="export-settings-btn"
              >
                <Download size={13.5} />
                <span>{t('settingsExport')}</span>
              </Button>
              <Button
                variant="tonal"
                size="sm"
                onClick={() => setImportOpen(true)}
                data-testid="import-settings-btn"
              >
                <Upload size={13.5} />
                <span>{t('settingsImport')}</span>
              </Button>
              <IconButton
                variant="tonal"
                size="sm"
                label={t('bundlesRefresh')}
                onClick={() => void handleReload()}
              >
                <RefreshCw size={14} />
              </IconButton>
              {!useTopBarFab && (
                <Button
                  variant="cobalt"
                  size="sm"
                  data-testid="add-provider-btn"
                  onClick={addProvider}
                >
                  <Plus size={13.5} />
                  <span>{t('addProvider')}</span>
                </Button>
              )}
            </div>
          </div>

          {error && (
            <div role="alert" className="glass-pane-mosaic overflow-hidden rounded-2xl">
              <div className="glass-mosaic-rose flex items-start justify-between gap-3 px-4 py-3.5">
                <div className="flex min-w-0 items-start gap-2.5">
                  <AlertCircle
                    size={15}
                    className="mt-0.5 shrink-0 text-rose-600 dark:text-rose-400"
                  />
                  <div className="min-w-0 text-[13px] leading-relaxed text-foreground select-text">
                    {error}
                  </div>
                </div>
                <Button variant="tonal" size="xs" onClick={() => void load()}>
                  <RefreshCw size={13} />
                  <span>{t('bundlesRefresh')}</span>
                </Button>
              </div>
            </div>
          )}

          {issues.length > 0 && (
            <div
              data-testid="config-issues-card"
              className="glass-pane-mosaic overflow-hidden rounded-2xl"
            >
              <div className="glass-mosaic-rose flex items-start gap-2.5 px-4 py-3.5">
                <AlertCircle
                  size={15}
                  className="mt-0.5 shrink-0 text-rose-600 dark:text-rose-400"
                />
                <div className="min-w-0 flex-1">
                  <div className="mb-1 text-sm font-medium text-destructive">Config issues</div>
                  {issues.map((issue, idx) => (
                    <div key={idx} className="text-xs leading-relaxed text-foreground/85">
                      {issue}
                    </div>
                  ))}
                </div>
              </div>
            </div>
          )}

          {providers.length === 0 ? (
            <div className="glass-pane-mosaic overflow-hidden rounded-2xl">
              <div className="glass-mosaic-card flex flex-col items-center gap-3 px-6 py-10 text-center">
                <span className="text-[13px] text-muted-foreground">{t('noProviders')}</span>
                <Button variant="cobalt" size="sm" onClick={addProvider}>
                  <Plus size={13.5} />
                  <span>{t('addProvider')}</span>
                </Button>
              </div>
            </div>
          ) : (
            providers.map((provider, pIdx) => {
              const revealed = Boolean(revealedKeys[provider.idKey]);
              const isConfigured = Boolean(provider.name.trim() && provider.baseUrl.trim());
              return (
                <section
                  key={provider.idKey}
                  className="glass-pane-mosaic overflow-hidden rounded-2xl"
                >
                  <div className="glass-mosaic-card min-w-0 divide-y divide-glass-lead-line-subtle">
                    <div className="flex min-w-0 items-center justify-between gap-3 px-4 py-3">
                      <div className="flex min-w-0 items-center gap-2">
                        <span
                          aria-hidden="true"
                          className={cn(
                            'size-1.5 shrink-0 rounded-full',
                            isConfigured ? 'bg-emerald-500' : 'bg-amber-500',
                          )}
                        />
                        <h2 className="m-0 truncate text-[14px] font-medium text-foreground">
                          {provider.name || t('untitledProvider')}
                        </h2>
                        <Badge variant="secondary" className="shrink-0 font-mono text-[11px]">
                          {provider.apiType}
                        </Badge>
                      </div>
                      <IconButton
                        variant="destructive"
                        size="xs"
                        label={t('deleteProvider')}
                        onClick={() =>
                          setProviders((prev) => prev.filter((_, i) => i !== pIdx))
                        }
                      >
                        <Trash2 size={14} />
                      </IconButton>
                    </div>

                    <div className="grid grid-cols-1 gap-3 px-4 py-3.5 sm:grid-cols-2">
                      <TextField
                        label={t('providerName')}
                        placeholder={t('providerNameHint')}
                        value={provider.name}
                        onChange={(e) =>
                          updateProvider(pIdx, (item) => ({ ...item, name: e.target.value }))
                        }
                      />
                      <div className="flex flex-col gap-1.5">
                        <span className="text-xs font-medium text-foreground/85">
                          {t('protocol')}
                        </span>
                        <Select
                          value={provider.apiType}
                          onValueChange={(val) => {
                            if (!val) return;
                            updateProvider(pIdx, (item) => ({ ...item, apiType: val }));
                          }}
                        >
                          <SelectTrigger aria-label={t('protocol')} className="h-10">
                            <SelectValue />
                          </SelectTrigger>
                          <SelectContent>
                            {apiTypes.map((type) => (
                              <SelectItem key={type} value={type}>
                                {type}
                              </SelectItem>
                            ))}
                          </SelectContent>
                        </Select>
                      </div>
                      <TextField
                        label={t('baseUrl')}
                        value={provider.baseUrl}
                        onChange={(e) =>
                          updateProvider(pIdx, (item) => ({ ...item, baseUrl: e.target.value }))
                        }
                      />
                      <div className="flex items-end gap-1.5">
                        <TextField
                          label={t('apiKey')}
                          type={revealed ? 'text' : 'password'}
                          value={provider.apiKey}
                          containerClassName="flex-1"
                          onChange={(e) =>
                            updateProvider(pIdx, (item) => ({ ...item, apiKey: e.target.value }))
                          }
                        />
                        <IconButton
                          variant="tonal"
                          size="default"
                          label={revealed ? t('hideApiKey') : t('showApiKey')}
                          onClick={() =>
                            setRevealedKeys((prev) => ({
                              ...prev,
                              [provider.idKey]: !revealed,
                            }))
                          }
                        >
                          {revealed ? <EyeOff size={16} /> : <Eye size={16} />}
                        </IconButton>
                      </div>
                    </div>

                    <div className="flex flex-col divide-y divide-glass-lead-line-subtle">
                      <div className="flex items-center justify-between gap-2 px-4 py-2.5">
                        <div className="flex items-baseline gap-1.5">
                          <span className="text-xs font-medium text-muted-foreground">
                            {t('models')}
                          </span>
                          <span className="font-mono text-xs text-muted-foreground tabular-nums">
                            {provider.models.length}
                          </span>
                        </div>
                        <Button
                          variant="cobalt"
                          size="xs"
                          onClick={() => {
                            const modelKey = `m-${Date.now()}`;
                            setExpandedModels((prev) => ({ ...prev, [modelKey]: true }));
                            updateProvider(pIdx, (item) => ({
                              ...item,
                              models: [
                                ...item.models,
                                {
                                  idKey: modelKey,
                                  name: '',
                                  id: '',
                                  contextLength: '',
                                  maxOutputTokens: '',
                                  input: ['text'],
                                  efforts: [],
                                },
                              ],
                            }));
                          }}
                        >
                          <Plus size={13} />
                          <span>{t('addModel')}</span>
                        </Button>
                      </div>

                      {provider.models.map((m, mIdx) => {
                        const expanded = Boolean(expandedModels[m.idKey]);
                        return (
                          <div
                            key={m.idKey}
                            data-testid={`model-entry-${m.idKey}`}
                            className="flex flex-col"
                          >
                            <div className="ride-pressable-row flex min-h-[46px] items-center gap-1 px-3 py-1.5">
                              <button
                                type="button"
                                aria-expanded={expanded}
                                aria-label={`${expanded ? t('collapseModel') : t('expandModel')} ${m.name || t('modelName')}`}
                                data-testid={`model-toggle-${m.idKey}`}
                                onClick={() =>
                                  setExpandedModels((prev) => ({ ...prev, [m.idKey]: !expanded }))
                                }
                                className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 rounded-lg px-1.5 py-1 text-left outline-none focus-visible:ring-[3px] focus-visible:ring-ring/40"
                              >
                                <span
                                  className="inline-flex items-center justify-center text-muted-foreground transition-transform duration-200 motion-reduce:transition-none"
                                  style={{ transform: expanded ? 'rotate(0deg)' : 'rotate(-90deg)' }}
                                >
                                  <ChevronDown size={15} />
                                </span>
                                <span className="truncate text-[13.5px] font-medium text-foreground">
                                  {m.name || t('modelName')}
                                </span>
                                {m.id && (
                                  <span className="truncate font-mono text-xs text-muted-foreground">
                                    {m.id}
                                  </span>
                                )}
                                {m.efforts.length > 0 && (
                                  <span className="ml-auto shrink-0 font-mono text-[11px] text-muted-foreground">
                                    {m.efforts.join(' · ')}
                                  </span>
                                )}
                              </button>
                              <IconButton
                                variant="destructive"
                                size="xs"
                                label={t('deleteModel')}
                                onClick={() =>
                                  updateProvider(pIdx, (pItem) => ({
                                    ...pItem,
                                    models: pItem.models.filter((_, mi) => mi !== mIdx),
                                  }))
                                }
                              >
                                <Trash2 size={14} />
                              </IconButton>
                            </div>
                            <PageTransition
                              transitionKey={expanded ? 'open' : 'closed'}
                              variant="drill"
                            >
                              {expanded && (
                                <div className="flex flex-col gap-3 border-t border-glass-lead-line-subtle bg-glass-inset px-4 py-3.5">
                                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                                    <TextField
                                      label={t('modelName')}
                                      placeholder={t('modelNameHint')}
                                      value={m.name}
                                      onChange={(e) =>
                                        updateModel(pIdx, mIdx, (mItem) => ({
                                          ...mItem,
                                          name: e.target.value,
                                        }))
                                      }
                                    />
                                    <TextField
                                      label={t('upstreamId')}
                                      placeholder={t('upstreamIdHint')}
                                      value={m.id}
                                      onChange={(e) =>
                                        updateModel(pIdx, mIdx, (mItem) => ({
                                          ...mItem,
                                          id: e.target.value,
                                        }))
                                      }
                                    />
                                    <TextField
                                      label={t('contextWindow')}
                                      placeholder={t('contextWindowHint')}
                                      value={m.contextLength}
                                      onChange={(e) =>
                                        updateModel(pIdx, mIdx, (mItem) => ({
                                          ...mItem,
                                          contextLength: e.target.value,
                                        }))
                                      }
                                    />
                                    <TextField
                                      label={t('maxOutputTokens')}
                                      placeholder={t('maxOutputHint')}
                                      value={m.maxOutputTokens}
                                      onChange={(e) =>
                                        updateModel(pIdx, mIdx, (mItem) => ({
                                          ...mItem,
                                          maxOutputTokens: e.target.value,
                                        }))
                                      }
                                    />
                                  </div>
                                  <div className="flex flex-wrap items-center gap-1.5">
                                    <span className="mr-1 text-xs font-medium text-muted-foreground">
                                      {t('thinkingEffort')}
                                    </span>
                                    {effortChoices.map((eff) => {
                                      const active = m.efforts.includes(eff);
                                      return (
                                        <Chip
                                          key={eff}
                                          variant="filter"
                                          selected={active}
                                          onClick={() =>
                                            updateModel(pIdx, mIdx, (mItem) => ({
                                              ...mItem,
                                              efforts: active
                                                ? mItem.efforts.filter((x) => x !== eff)
                                                : [...mItem.efforts, eff],
                                            }))
                                          }
                                        >
                                          {eff}
                                        </Chip>
                                      );
                                    })}
                                  </div>
                                </div>
                              )}
                            </PageTransition>
                          </div>
                        );
                      })}
                    </div>
                  </div>
                </section>
              );
            })
          )}

          {!useTopBarFab && (
            <div className="flex justify-end">
              <Button
                variant="default"
                size="default"
                disabled={saving}
                data-testid="save-config-btn"
                onClick={() => void handleSave()}
              >
                {saving ? t('saving') : t('save')}
              </Button>
            </div>
          )}

          <Dialog
            open={exportText !== null}
            onOpenChange={(open) => {
              if (!open) setExportText(null);
            }}
            title={t('settingsExport')}
            description={t('settingsSensitiveWarning')}
            actions={
              <>
                <Button
                  variant="tonal"
                  onClick={() => {
                    if (exportText) {
                      void sdk.ui.copyText(exportText);
                    }
                    showToast(t('errorDetailsCopied'), 'success');
                  }}
                >
                  {t('copyErrorDetails')}
                </Button>
                <Button variant="tonal" onClick={() => setExportText(null)}>
                  {t('close')}
                </Button>
              </>
            }
          >
            <Textarea readOnly value={exportText ?? ''} rows={10} className="font-mono text-xs" />
          </Dialog>

          <Dialog
            open={importOpen}
            onOpenChange={setImportOpen}
            title={t('settingsImport')}
            description={t('settingsImportConfirm')}
            actions={
              <>
                <Button variant="tonal" onClick={() => setImportOpen(false)}>
                  {t('cancel')}
                </Button>
                <Button
                  variant="default"
                  size="default"
                  disabled={!importText.trim() || importIssues.length > 0}
                  data-testid="confirm-import-settings-btn"
                  onClick={() => void handleConfirmImport()}
                >
                  {t('settingsImport')}
                </Button>
              </>
            }
          >
            <div className="flex flex-col gap-2">
              <Textarea
                data-testid="import-settings-textarea"
                rows={8}
                value={importText}
                onChange={(e) => void handleValidateImport(e.target.value)}
                placeholder='{"providers": {...}}'
                className="font-mono text-xs"
              />
              {importIssues.length > 0 && (
                <div className="text-xs text-destructive">{importIssues.join('\n')}</div>
              )}
            </div>
          </Dialog>
        </div>
      </div>
    </SafeArea>
  );
}
