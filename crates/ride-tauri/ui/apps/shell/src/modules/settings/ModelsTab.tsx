import { useCallback, useEffect, useState } from 'react';
import { Download, Eye, EyeOff, Plus, RefreshCw, Trash2, Upload } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  Card,
  Chip,
  Dialog,
  IconButton,
  ProgressRing,
  TextField,
  useToast,
} from '@ride/ui';
import type { ConfigDocument, ConfigModelSpec, ConfigProviderSpec } from '@ride/sdk';
import type { HostBridge } from '../../state/hostBridge';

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

export interface ModelsTabProps {
  bridge: HostBridge;
}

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

export function ModelsTab({ bridge }: ModelsTabProps) {
  const { t } = useTranslation();
  const { showToast } = useToast();

  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [issues, setIssues] = useState<string[]>([]);
  const [apiTypes, setApiTypes] = useState<string[]>(['anthropic', 'openai-responses', 'openai-completions']);
  const [defaultApiType, setDefaultApiType] = useState('anthropic');
  const [effortChoices, setEffortChoices] = useState<string[]>(['low', 'medium', 'high']);
  const [rawDoc, setRawDoc] = useState<ConfigDocument>({});
  const [providers, setProviders] = useState<ProviderDraft[]>([]);
  const [revealedKeys, setRevealedKeys] = useState<Record<string, boolean>>({});

  // Import/Export dialogs
  const [exportText, setExportText] = useState<string | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState('');
  const [importIssues, setImportIssues] = useState<string[]>([]);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const [meta, cfg] = await Promise.all([
        bridge.meta?.() ?? Promise.resolve({ efforts: ['low', 'medium', 'high'], api_types: ['anthropic', 'openai-responses'], default_api_type: 'anthropic' }),
        bridge.getConfig?.() ?? Promise.resolve({}),
      ]);
      setApiTypes(meta.api_types);
      setDefaultApiType(meta.default_api_type);
      setEffortChoices(meta.efforts);
      const doc = (cfg as ConfigDocument) ?? {};
      setRawDoc(doc);
      setProviders(toDrafts(doc, meta.default_api_type));
      const foundIssues = await bridge.configIssues?.(JSON.stringify(doc)).catch(() => []) ?? [];
      setIssues(foundIssues);
    } catch (err) {
      setError(t('loadFailed', { error: err instanceof Error ? err.message : String(err) }));
    } finally {
      setLoading(false);
    }
  }, [bridge, t]);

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

  const handleSave = async () => {
    const validationErr = validateProviderDrafts(providers, t);
    if (validationErr) {
      setError(validationErr);
      return;
    }
    setSaving(true);
    setError(null);
    try {
      const nextDoc = buildConfigPayload();
      const foundIssues = await bridge.configIssues?.(JSON.stringify(nextDoc)).catch(() => []) ?? [];
      setIssues(foundIssues);
      if (foundIssues.length > 0) {
        setError(foundIssues.join('; '));
        return;
      }
      const savedModels = await bridge.saveConfig?.(nextDoc);
      showToast(
        t('savedConfig', {
          summary: t('manyModelsNamed', {
            count: savedModels?.length ?? 0,
            names: (savedModels ?? []).map((m) => m.name).join(', '),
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
      const reply = await bridge.reloadConfig?.();
      if (reply) {
        showToast(t('reloadedConfig', { summary: reply.summary }), 'success');
      }
      await load();
    } catch (err) {
      showToast(t('reloadFailed', { error: err instanceof Error ? err.message : String(err) }), 'error');
    }
  };

  const handleExport = async () => {
    try {
      const raw = await bridge.exportSettings?.();
      if (raw !== undefined) {
        setExportText(raw);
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
    const found = await bridge.configIssues?.(raw).catch((e) => [String(e)]) ?? [];
    setImportIssues(found);
  };

  const handleConfirmImport = async () => {
    try {
      await bridge.importSettings?.(importText);
      setImportOpen(false);
      setImportText('');
      showToast(t('importDone'), 'success');
      await load();
    } catch (err) {
      setImportIssues([err instanceof Error ? err.message : String(err)]);
    }
  };

  if (loading) {
    return (
      <div style={{ display: 'flex', alignItems: 'center', gap: '8px', padding: '16px' }}>
        <ProgressRing size={20} />
        <span>{t('loadingModelConfig')}</span>
      </div>
    );
  }

  return (
    <div data-testid="settings-models-tab" style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap', gap: '8px' }}>
        <div>
          <div style={{ fontSize: 'var(--md-sys-typescale-title-medium-size)', fontWeight: 500 }}>
            {t('models')}
          </div>
          <div style={{ fontSize: '13px', color: 'var(--md-sys-color-on-surface-variant)' }}>
            {t('modelsDescription')}
          </div>
        </div>
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
          <Button variant="outlined" size="xs" onClick={() => void handleExport()} data-testid="export-settings-btn">
            <Download size={14} />
            <span>{t('settingsExport')}</span>
          </Button>
          <Button variant="outlined" size="xs" onClick={() => setImportOpen(true)} data-testid="import-settings-btn">
            <Upload size={14} />
            <span>{t('settingsImport')}</span>
          </Button>
          <Button variant="outlined" size="xs" onClick={() => void handleReload()}>
            <RefreshCw size={14} />
            <span>{t('bundlesRefresh')}</span>
          </Button>
          <Button
            variant="tonal"
            size="xs"
            data-testid="add-provider-btn"
            onClick={() =>
              setProviders((prev) => [
                ...prev,
                {
                  idKey: `p-${Date.now()}`,
                  name: '',
                  apiType: defaultApiType,
                  authHeader: '',
                  baseUrl: '',
                  apiKey: '',
                  models: [
                    {
                      idKey: `m-${Date.now()}`,
                      name: '',
                      id: '',
                      contextLength: '',
                      maxOutputTokens: '',
                      input: ['text'],
                      efforts: [],
                    },
                  ],
                },
              ])
            }
          >
            <Plus size={14} />
            <span>{t('addProvider')}</span>
          </Button>
        </div>
      </div>

      {error && (
        <Card variant="outlined" style={{ borderColor: 'var(--md-sys-color-error)', color: 'var(--md-sys-color-error)' }}>
          {error}
        </Card>
      )}
      {issues.length > 0 && (
        <Card variant="outlined" data-testid="config-issues-card">
          <div style={{ fontWeight: 500, color: 'var(--md-sys-color-error)', marginBottom: '4px' }}>
            Config issues
          </div>
          {issues.map((issue, idx) => (
            <div key={idx} style={{ fontSize: '13px' }}>{issue}</div>
          ))}
        </Card>
      )}

      {providers.length === 0 ? (
        <Card variant="filled">{t('noProviders')}</Card>
      ) : (
        providers.map((provider, pIdx) => {
          const revealed = Boolean(revealedKeys[provider.idKey]);
          return (
            <Card key={provider.idKey} variant="filled" style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '8px' }}>
                <span style={{ fontWeight: 500 }}>{provider.name || t('untitledProvider')}</span>
                <IconButton
                  label={t('deleteProvider')}
                  onClick={() => setProviders((prev) => prev.filter((_, i) => i !== pIdx))}
                >
                  <Trash2 size={16} />
                </IconButton>
              </div>

              <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(220px, 1fr))', gap: '10px' }}>
                <TextField
                  label={t('providerName')}
                  placeholder={t('providerNameHint')}
                  value={provider.name}
                  onChange={(e) =>
                    setProviders((prev) =>
                      prev.map((item, i) => (i === pIdx ? { ...item, name: e.target.value } : item)),
                    )
                  }
                />
                <label style={{ display: 'flex', flexDirection: 'column', gap: '4px', fontSize: '12px' }}>
                  <span>{t('protocol')}</span>
                  <select
                    value={provider.apiType}
                    onChange={(e) =>
                      setProviders((prev) =>
                        prev.map((item, i) => (i === pIdx ? { ...item, apiType: e.target.value } : item)),
                      )
                    }
                    style={{
                      height: '44px',
                      borderRadius: '12px',
                      paddingInline: '12px',
                      border: '1px solid var(--md-sys-color-outline)',
                      background: 'var(--md-sys-color-surface)',
                      color: 'var(--md-sys-color-on-surface)',
                    }}
                  >
                    {apiTypes.map((type) => (
                      <option key={type} value={type}>
                        {type}
                      </option>
                    ))}
                  </select>
                </label>
                <TextField
                  label={t('baseUrl')}
                  value={provider.baseUrl}
                  onChange={(e) =>
                    setProviders((prev) =>
                      prev.map((item, i) => (i === pIdx ? { ...item, baseUrl: e.target.value } : item)),
                    )
                  }
                />
                <div style={{ display: 'flex', alignItems: 'flex-end', gap: '4px' }}>
                  <TextField
                    label={t('apiKey')}
                    type={revealed ? 'text' : 'password'}
                    value={provider.apiKey}
                    style={{ flex: 1 }}
                    onChange={(e) =>
                      setProviders((prev) =>
                        prev.map((item, i) => (i === pIdx ? { ...item, apiKey: e.target.value } : item)),
                      )
                    }
                  />
                  <IconButton
                    label={revealed ? t('hideApiKey') : t('showApiKey')}
                    onClick={() =>
                      setRevealedKeys((prev) => ({ ...prev, [provider.idKey]: !revealed }))
                    }
                  >
                    {revealed ? <EyeOff size={16} /> : <Eye size={16} />}
                  </IconButton>
                </div>
              </div>

              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', marginTop: '4px' }}>
                <span style={{ fontSize: '12px', fontWeight: 600, color: 'var(--md-sys-color-on-surface-variant)' }}>
                  {t('modelsCount', { count: provider.models.length })}
                </span>
                <Button
                  variant="text"
                  size="xs"
                  onClick={() =>
                    setProviders((prev) =>
                      prev.map((item, i) =>
                        i === pIdx
                          ? {
                              ...item,
                              models: [
                                ...item.models,
                                {
                                  idKey: `m-${Date.now()}`,
                                  name: '',
                                  id: '',
                                  contextLength: '',
                                  maxOutputTokens: '',
                                  input: ['text'],
                                  efforts: [],
                                },
                              ],
                            }
                          : item,
                      ),
                    )
                  }
                >
                  {t('addModel')}
                </Button>
              </div>

              {provider.models.map((m, mIdx) => (
                <div
                  key={m.idKey}
                  style={{
                    padding: '10px 12px',
                    borderRadius: '12px',
                    background: 'var(--md-sys-color-surface-container-low)',
                    display: 'flex',
                    flexDirection: 'column',
                    gap: '8px',
                  }}
                >
                  <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(160px, 1fr))', gap: '8px', alignItems: 'end' }}>
                    <TextField
                      label={t('modelName')}
                      placeholder={t('modelNameHint')}
                      value={m.name}
                      onChange={(e) =>
                        setProviders((prev) =>
                          prev.map((pItem, pi) =>
                            pi === pIdx
                              ? {
                                  ...pItem,
                                  models: pItem.models.map((mItem, mi) =>
                                    mi === mIdx ? { ...mItem, name: e.target.value } : mItem,
                                  ),
                                }
                              : pItem,
                          ),
                        )
                      }
                    />
                    <TextField
                      label={t('upstreamId')}
                      placeholder={t('upstreamIdHint')}
                      value={m.id}
                      onChange={(e) =>
                        setProviders((prev) =>
                          prev.map((pItem, pi) =>
                            pi === pIdx
                              ? {
                                  ...pItem,
                                  models: pItem.models.map((mItem, mi) =>
                                    mi === mIdx ? { ...mItem, id: e.target.value } : mItem,
                                  ),
                                }
                              : pItem,
                          ),
                        )
                      }
                    />
                    <TextField
                      label={t('contextWindow')}
                      placeholder={t('contextWindowHint')}
                      value={m.contextLength}
                      onChange={(e) =>
                        setProviders((prev) =>
                          prev.map((pItem, pi) =>
                            pi === pIdx
                              ? {
                                  ...pItem,
                                  models: pItem.models.map((mItem, mi) =>
                                    mi === mIdx ? { ...mItem, contextLength: e.target.value } : mItem,
                                  ),
                                }
                              : pItem,
                          ),
                        )
                      }
                    />
                    <div style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
                      <TextField
                        label={t('maxOutputTokens')}
                        placeholder={t('maxOutputHint')}
                        value={m.maxOutputTokens}
                        style={{ flex: 1 }}
                        onChange={(e) =>
                          setProviders((prev) =>
                            prev.map((pItem, pi) =>
                              pi === pIdx
                                ? {
                                    ...pItem,
                                    models: pItem.models.map((mItem, mi) =>
                                      mi === mIdx ? { ...mItem, maxOutputTokens: e.target.value } : mItem,
                                    ),
                                  }
                                : pItem,
                            ),
                          )
                        }
                      />
                      <IconButton
                        label={t('deleteModel')}
                        onClick={() =>
                          setProviders((prev) =>
                            prev.map((pItem, pi) =>
                              pi === pIdx
                                ? { ...pItem, models: pItem.models.filter((_, mi) => mi !== mIdx) }
                                : pItem,
                            ),
                          )
                        }
                      >
                        <Trash2 size={15} />
                      </IconButton>
                    </div>
                  </div>
                  <div style={{ display: 'flex', flexWrap: 'wrap', gap: '6px' }}>
                    {effortChoices.map((eff) => {
                      const active = m.efforts.includes(eff);
                      return (
                        <Chip
                          key={eff}
                          variant="filter"
                          selected={active}
                          onClick={() =>
                            setProviders((prev) =>
                              prev.map((pItem, pi) =>
                                pi === pIdx
                                  ? {
                                      ...pItem,
                                      models: pItem.models.map((mItem, mi) =>
                                        mi === mIdx
                                          ? {
                                              ...mItem,
                                              efforts: active
                                                ? mItem.efforts.filter((x) => x !== eff)
                                                : [...mItem.efforts, eff],
                                            }
                                          : mItem,
                                      ),
                                    }
                                  : pItem,
                              ),
                            )
                          }
                        >
                          {eff}
                        </Chip>
                      );
                    })}
                  </div>
                </div>
              ))}
            </Card>
          );
        })
      )}

      <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
        <Button
          variant="filled"
          disabled={saving}
          data-testid="save-config-btn"
          onClick={() => void handleSave()}
        >
          {saving ? t('saving') : t('save')}
        </Button>
      </div>

      {/* Export Dialog */}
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
                if (exportText) void navigator.clipboard?.writeText(exportText);
                showToast(t('errorDetailsCopied'), 'success');
              }}
            >
              {t('copyErrorDetails')}
            </Button>
            <Button variant="filled" onClick={() => setExportText(null)}>
              {t('close')}
            </Button>
          </>
        }
      >
        <textarea
          readOnly
          value={exportText ?? ''}
          rows={10}
          style={{
            width: '100%',
            fontFamily: 'var(--md-sys-typescale-mono-font)',
            fontSize: '12px',
            borderRadius: '12px',
            padding: '10px',
            border: '1px solid var(--md-sys-color-outline)',
            background: 'var(--md-sys-color-surface-container-low)',
            color: 'var(--md-sys-color-on-surface)',
          }}
        />
      </Dialog>

      {/* Import Dialog */}
      <Dialog
        open={importOpen}
        onOpenChange={setImportOpen}
        title={t('settingsImport')}
        description={t('settingsImportConfirm')}
        actions={
          <>
            <Button variant="text" onClick={() => setImportOpen(false)}>
              {t('cancel')}
            </Button>
            <Button
              variant="filled"
              disabled={!importText.trim() || importIssues.length > 0}
              data-testid="confirm-import-settings-btn"
              onClick={() => void handleConfirmImport()}
            >
              {t('settingsImport')}
            </Button>
          </>
        }
      >
        <div style={{ display: 'flex', flexDirection: 'column', gap: '8px' }}>
          <textarea
            data-testid="import-settings-textarea"
            rows={8}
            value={importText}
            onChange={(e) => void handleValidateImport(e.target.value)}
            placeholder='{"providers": {...}}'
            style={{
              width: '100%',
              fontFamily: 'var(--md-sys-typescale-mono-font)',
              fontSize: '12px',
              borderRadius: '12px',
              padding: '10px',
              border: '1px solid var(--md-sys-color-outline)',
              background: 'var(--md-sys-color-surface-container-low)',
              color: 'var(--md-sys-color-on-surface)',
            }}
          />
          {importIssues.length > 0 && (
            <div style={{ color: 'var(--md-sys-color-error)', fontSize: '12px' }}>
              {importIssues.join('\n')}
            </div>
          )}
        </div>
      </Dialog>
    </div>
  );
}
