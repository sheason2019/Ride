import { useEffect, useState, type ReactNode } from 'react';
import { ChevronRight, Eye, EyeOff, Plus, RotateCcw, Trash2 } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  Button,
  Chip,
  CollapsibleContent,
  GlassSection,
  GlassSectionEmpty,
  GlassSectionHeader,
  IconButton,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Switch,
  Textarea,
  TextField,
  cn,
  formatCjkSpacing,
} from '@ride/ui';
import { resolveI18nLabel } from '../shared/types';
import {
  createEmptyNamedEntry,
  isFieldVisible,
  nextDraftId,
  type ConfigField,
  type ConfigNode,
  type KvPairDraft,
  type NamedEntryDraft,
} from './schemaTypes';

const EMPTY_SELECT_SENTINEL = '__ride_empty_option__';

export interface ConfigSectionMeta {
  title: ReactNode;
  description?: ReactNode;
  badge?: ReactNode;
  banner?: ReactNode;
  testId?: string;
  sectionRef?: (el: HTMLElement | null) => void;
  scrollMarginTop?: string;
}

export interface ConfigSchemaFormProps {
  node: ConfigNode;
  value: unknown;
  onChange: (next: unknown) => void;
  language: string;
  depth?: number;
  sectionMeta?: ConfigSectionMeta;
}

export function ConfigSchemaForm({
  node,
  value,
  onChange,
  language,
  depth = 0,
  sectionMeta,
}: ConfigSchemaFormProps) {
  switch (node.kind) {
    case 'object': {
      const obj =
        value && typeof value === 'object' && !Array.isArray(value)
          ? (value as Record<string, unknown>)
          : {};
      return (
        <ConfigFieldsGrid
          fields={node.fields}
          obj={obj}
          onChange={onChange}
          language={language}
          depth={depth}
        />
      );
    }
    case 'named_map': {
      const entries = Array.isArray(value) ? (value as NamedEntryDraft[]) : [];
      return (
        <NamedMapEditor
          node={node}
          entries={entries}
          onChange={onChange}
          language={language}
          depth={depth}
          sectionMeta={sectionMeta}
        />
      );
    }
    case 'string':
      return (
        <StringEditor
          node={node}
          value={typeof value === 'string' ? value : ''}
          onChange={onChange}
          language={language}
        />
      );
    case 'secret':
      return (
        <SecretEditor
          placeholder={resolveI18nLabel(node.placeholder, node.placeholder_i18n, language)}
          value={typeof value === 'string' ? value : ''}
          onChange={onChange}
        />
      );
    case 'integer':
      return (
        <TextField
          type="number"
          inputMode="numeric"
          min={node.min ?? undefined}
          max={node.max ?? undefined}
          placeholder={node.placeholder ?? undefined}
          value={typeof value === 'string' ? value : ''}
          onChange={(e) => onChange(e.target.value)}
        />
      );
    case 'boolean':
      return (
        <Switch
          checked={Boolean(value)}
          onCheckedChange={(checked) => onChange(checked)}
        />
      );
    case 'select': {
      const cur = typeof value === 'string' ? value : (node.default ?? '');
      const wireValue = cur === '' ? EMPTY_SELECT_SENTINEL : cur;
      const selectedOpt = node.options.find((o) => o.value === cur);
      return (
        <Select
          value={wireValue}
          onValueChange={(next) =>
            onChange(next === EMPTY_SELECT_SENTINEL ? '' : String(next ?? ''))
          }
        >
          <SelectTrigger>
            <SelectValue>
              {selectedOpt
                ? resolveI18nLabel(selectedOpt.label, selectedOpt.label_i18n, language)
                : cur}
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            {node.options.map((opt) => {
              const optKey = opt.value === '' ? EMPTY_SELECT_SENTINEL : opt.value;
              return (
                <SelectItem key={optKey} value={optKey}>
                  {resolveI18nLabel(opt.label, opt.label_i18n, language)}
                </SelectItem>
              );
            })}
          </SelectContent>
        </Select>
      );
    }
    case 'multi_select': {
      const selected = Array.isArray(value)
        ? value.filter((v): v is string => typeof v === 'string')
        : [];
      return (
        <div className="flex flex-wrap gap-1.5">
          {node.options.map((opt) => {
            const active = selected.includes(opt.value);
            return (
              <Chip
                key={opt.value}
                variant="filter"
                selected={active}
                onClick={() => {
                  const next = active
                    ? selected.filter((item) => item !== opt.value)
                    : [...selected, opt.value];
                  onChange(next);
                }}
              >
                {resolveI18nLabel(opt.label, opt.label_i18n, language)}
              </Chip>
            );
          })}
        </div>
      );
    }
    case 'string_list': {
      const items = Array.isArray(value) ? (value as string[]) : [];
      return (
        <StringListEditor
          items={items}
          placeholder={resolveI18nLabel(
            node.item_placeholder,
            node.item_placeholder_i18n,
            language,
          )}
          onChange={onChange}
        />
      );
    }
    case 'kv_map': {
      const pairs = Array.isArray(value) ? (value as KvPairDraft[]) : [];
      return (
        <KvMapEditor
          pairs={pairs}
          keyPlaceholder={node.key_placeholder ?? undefined}
          valuePlaceholder={node.value_placeholder ?? undefined}
          secretValues={Boolean(node.secret_values)}
          onChange={onChange}
        />
      );
    }
  }
}

function ConfigFieldsGrid({
  fields,
  obj,
  onChange,
  language,
  depth,
}: {
  fields: ConfigField[];
  obj: Record<string, unknown>;
  onChange: (next: Record<string, unknown>) => void;
  language: string;
  depth: number;
}) {
  const { t } = useTranslation();
  const visible = fields.filter((f) => isFieldVisible(f, obj, fields));
  return (
    <div className="flex flex-col gap-3.5">
      {visible.map((field) => {
        const label = formatCjkSpacing(
          resolveI18nLabel(field.label, field.label_i18n, language),
        );
        const description = formatCjkSpacing(
          resolveI18nLabel(field.description, field.description_i18n, language),
        );
        if (field.schema.kind === 'named_map') {
          return (
            <ConfigSchemaForm
              key={field.key}
              node={field.schema}
              value={obj[field.key]}
              onChange={(nextVal) => onChange({ ...obj, [field.key]: nextVal })}
              language={language}
              depth={depth + 1}
              sectionMeta={{
                title: field.required ? (
                  <>
                    {label}
                    <span className="ml-0.5 text-destructive">*</span>
                  </>
                ) : (
                  label
                ),
                description: description || undefined,
              }}
            />
          );
        }
        const isSecret = field.schema.kind === 'secret';
        const secretConfigured = isSecret && Boolean(obj[`${field.key}_configured`]);
        const secretHint =
          isSecret && typeof obj[`${field.key}_hint`] === 'string'
            ? (obj[`${field.key}_hint`] as string)
            : undefined;
        const secretPendingClear = isSecret && Boolean(obj[`clear_${field.key}`]);
        const setSecretValue = (nextVal: string) => {
          const nextObj: Record<string, unknown> = { ...obj, [field.key]: nextVal };
          delete nextObj[`clear_${field.key}`];
          onChange(nextObj);
        };
        const toggleSecretClear = (clear: boolean) => {
          const nextObj: Record<string, unknown> = { ...obj, [field.key]: '' };
          if (clear) {
            nextObj[`clear_${field.key}`] = true;
          } else {
            delete nextObj[`clear_${field.key}`];
          }
          onChange(nextObj);
        };
        const isInlineSwitch = field.schema.kind === 'boolean';
        return (
          <div key={field.key} className="flex flex-col gap-1.5">
            {isInlineSwitch ? (
              <div className="flex items-center justify-between gap-3 py-0.5">
                <div className="min-w-0">
                  <div className="text-xs font-medium text-foreground/85">{label}</div>
                  {description && (
                    <div className="text-xs text-muted-foreground">{description}</div>
                  )}
                </div>
                <ConfigSchemaForm
                  node={field.schema}
                  value={obj[field.key]}
                  onChange={(nextVal) => onChange({ ...obj, [field.key]: nextVal })}
                  language={language}
                  depth={depth + 1}
                />
              </div>
            ) : (
              <>
                <div className="flex items-center justify-between gap-2">
                  <label className="text-xs font-medium text-foreground/85">
                    {label}
                    {field.required && <span className="ml-0.5 text-destructive">*</span>}
                  </label>
                  {secretConfigured && (
                    <Button
                      type="button"
                      variant="tonal"
                      size="xs"
                      onClick={() => toggleSecretClear(!secretPendingClear)}
                    >
                      {secretPendingClear ? <RotateCcw size={12} /> : <Trash2 size={12} />}
                      <span>
                        {formatCjkSpacing(
                          secretPendingClear ? t('integrationUndoClear') : t('integrationClear'),
                        )}
                      </span>
                    </Button>
                  )}
                </div>
                {description && (
                  <p className="m-0 text-xs text-muted-foreground">{description}</p>
                )}
                {isSecret && field.schema.kind === 'secret' ? (
                  <SecretEditor
                    placeholder={resolveI18nLabel(
                      field.schema.placeholder,
                      field.schema.placeholder_i18n,
                      language,
                    )}
                    value={typeof obj[field.key] === 'string' ? (obj[field.key] as string) : ''}
                    configured={secretConfigured}
                    keyHint={secretHint}
                    pendingClear={secretPendingClear}
                    onChange={setSecretValue}
                  />
                ) : (
                  <ConfigSchemaForm
                    node={field.schema}
                    value={obj[field.key]}
                    onChange={(nextVal) => onChange({ ...obj, [field.key]: nextVal })}
                    language={language}
                    depth={depth + 1}
                  />
                )}
              </>
            )}
          </div>
        );
      })}
    </div>
  );
}

function NamedMapEditor({
  node,
  entries,
  onChange,
  language,
  depth,
  sectionMeta,
}: {
  node: Extract<ConfigNode, { kind: 'named_map' }>;
  entries: NamedEntryDraft[];
  onChange: (next: NamedEntryDraft[]) => void;
  language: string;
  depth: number;
  sectionMeta?: ConfigSectionMeta;
}) {
  const { t } = useTranslation();
  const [expandedIds, setExpandedIds] = useState<Record<string, boolean>>({});
  const [lastAddedId, setLastAddedId] = useState<string | null>(null);
  const itemLabel = formatCjkSpacing(
    resolveI18nLabel(node.item_label, node.item_label_i18n, language),
  );
  const keyLabel = formatCjkSpacing(
    resolveI18nLabel(node.key_label, node.key_label_i18n, language),
  );
  const keyPlaceholder = resolveI18nLabel(
    node.key_placeholder,
    node.key_placeholder_i18n,
    language,
  );
  const isTopLevel = depth === 0;

  const toggle = (idKey: string) =>
    setExpandedIds((prev) => ({ ...prev, [idKey]: !prev[idKey] }));

  const addEntry = () => {
    const created = createEmptyNamedEntry(node.fields);
    setLastAddedId(created.idKey);
    setExpandedIds((prev) => ({ ...prev, [created.idKey]: true }));
    onChange([...entries, created]);
  };

  return (
    <GlassSection
      ref={sectionMeta?.sectionRef}
      variant={isTopLevel ? 'card' : 'inset'}
      data-testid={sectionMeta?.testId}
      style={
        sectionMeta?.scrollMarginTop
          ? { scrollMarginTop: sectionMeta.scrollMarginTop }
          : undefined
      }
    >
      <GlassSectionHeader
        headingAs={isTopLevel ? 'h2' : 'h3'}
        compact={!isTopLevel}
        title={sectionMeta?.title ?? itemLabel}
        count={entries.length}
        badge={sectionMeta?.badge}
        description={sectionMeta?.description}
        actions={
          <Button
            type="button"
            variant="cobalt"
            size={isTopLevel ? 'sm' : 'xs'}
            onClick={addEntry}
            data-testid={`add-entry-btn-${depth}`}
          >
            <Plus size={13} />
            <span>{formatCjkSpacing(t('addItem', { item: itemLabel }))}</span>
          </Button>
        }
      />

      {sectionMeta?.banner && (
        <div className="px-4 py-3">{sectionMeta.banner}</div>
      )}

      {entries.length === 0 ? (
        <GlassSectionEmpty compact={!isTopLevel}>
          {formatCjkSpacing(t('noEntriesConfigured', { item: itemLabel }))}
        </GlassSectionEmpty>
      ) : (
        entries.map((entry) => {
          const isOpen = Boolean(expandedIds[entry.idKey]);
          const displayName = formatCjkSpacing(
            entry.key.trim() || t('untitledEntry', { item: itemLabel }),
          );
          return (
            <div key={entry.idKey} className="flex flex-col">
              <div
                className={cn(
                  'ride-pressable-row relative flex min-w-0 items-center justify-between gap-3',
                  isTopLevel ? 'min-h-[52px] px-4 py-2.5' : 'min-h-11 px-3.5 py-2',
                )}
              >
                <button
                  type="button"
                  aria-expanded={isOpen}
                  aria-label={formatCjkSpacing(
                    isOpen
                      ? t('collapseEntry', { item: itemLabel, name: displayName })
                      : t('expandEntry', { item: itemLabel, name: displayName }),
                  )}
                  onClick={() => toggle(entry.idKey)}
                  className="flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 text-left outline-none after:absolute after:inset-0 after:content-[''] focus-visible:outline-none focus-visible:after:ring-2 focus-visible:after:ring-inset focus-visible:after:ring-ring"
                >
                  <ChevronRight
                    size={14}
                    aria-hidden="true"
                    className={cn(
                      'shrink-0 text-muted-foreground transition-transform duration-200 ease-[var(--ease-out-quint)] motion-reduce:transition-none',
                      isOpen && 'rotate-90 text-foreground',
                    )}
                  />
                  <span className="truncate text-sm font-medium text-foreground">
                    {displayName}
                  </span>
                </button>
                {isOpen && (
                  <Button
                    type="button"
                    variant="destructive"
                    size="xs"
                    className="relative z-10 shrink-0"
                    aria-label={t('removeItem')}
                    onClick={() => onChange(entries.filter((e) => e.idKey !== entry.idKey))}
                  >
                    <Trash2 size={13} />
                    <span>{t('removeItem')}</span>
                  </Button>
                )}
              </div>
              <CollapsibleContent
                open={isOpen}
                animateInitialOpen={lastAddedId === entry.idKey}
              >
                <div className="flex flex-col gap-3.5 border-t border-glass-lead-line-subtle px-4 py-3.5">
                  <TextField
                    label={keyLabel}
                    placeholder={keyPlaceholder || undefined}
                    value={entry.key}
                    onChange={(e) =>
                      onChange(
                        entries.map((item) =>
                          item.idKey === entry.idKey
                            ? { ...item, key: e.target.value }
                            : item,
                        ),
                      )
                    }
                  />
                  <ConfigFieldsGrid
                    fields={node.fields}
                    obj={entry.fields}
                    onChange={(nextFields) =>
                      onChange(
                        entries.map((item) =>
                          item.idKey === entry.idKey
                            ? { ...item, fields: nextFields }
                            : item,
                        ),
                      )
                    }
                    language={language}
                    depth={depth + 1}
                  />
                </div>
              </CollapsibleContent>
            </div>
          );
        })
      )}
    </GlassSection>
  );
}

function StringEditor({
  node,
  value,
  onChange,
  language,
}: {
  node: Extract<ConfigNode, { kind: 'string' }>;
  value: string;
  onChange: (next: string) => void;
  language: string;
}) {
  const placeholder = resolveI18nLabel(node.placeholder, node.placeholder_i18n, language);
  if (node.multiline) {
    return (
      <Textarea
        rows={3}
        placeholder={placeholder || undefined}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        className="resize-y"
      />
    );
  }
  return (
    <TextField
      placeholder={placeholder || undefined}
      value={value}
      onChange={(e) => onChange(e.target.value)}
    />
  );
}

function SecretEditor({
  value,
  placeholder,
  configured = false,
  keyHint,
  pendingClear = false,
  onChange,
}: {
  value: string;
  placeholder: string;
  configured?: boolean;
  keyHint?: string;
  pendingClear?: boolean;
  onChange: (next: string) => void;
}) {
  const { t } = useTranslation();
  const [revealed, setRevealed] = useState(false);
  useEffect(() => {
    if (value.length === 0) {
      setRevealed(false);
    }
  }, [value]);
  const isRevealed = value.length > 0 && revealed;
  const resolvedPlaceholder = pendingClear
    ? formatCjkSpacing(t('integrationClearedPending'))
    : configured
      ? formatCjkSpacing(
          keyHint
            ? t('secretConfiguredPlaceholder', { hint: keyHint })
            : t('secretConfiguredNoHintPlaceholder'),
        )
      : placeholder;
  return (
    <TextField
      type={isRevealed ? 'text' : 'password'}
      placeholder={resolvedPlaceholder || undefined}
      value={value}
      onChange={(e) => {
        if (e.target.value.length === 0) {
          setRevealed(false);
        }
        onChange(e.target.value);
      }}
      trailingIcon={
        value.length > 0 ? (
          <IconButton
            variant="ghost"
            size="xs"
            label={isRevealed ? t('hideSecret') : t('showSecret')}
            onClick={() => setRevealed((prev) => !prev)}
          >
            {isRevealed ? <EyeOff size={14} /> : <Eye size={14} />}
          </IconButton>
        ) : undefined
      }
    />
  );
}

function StringListEditor({
  items,
  placeholder,
  onChange,
}: {
  items: string[];
  placeholder: string;
  onChange: (next: string[]) => void;
}) {
  const { t } = useTranslation();
  return (
    <div className="flex flex-col gap-2">
      {items.map((item, idx) => (
        <div key={idx} className="flex items-center gap-2">
          <div className="min-w-0 flex-1">
            <TextField
              placeholder={placeholder || undefined}
              value={item}
              onChange={(e) =>
                onChange(items.map((v, i) => (i === idx ? e.target.value : v)))
              }
            />
          </div>
          <IconButton
            variant="ghost"
            size="xs"
            label={t('removeItem')}
            className="text-muted-foreground hover:text-destructive"
            onClick={() => onChange(items.filter((_, i) => i !== idx))}
          >
            <Trash2 size={14} />
          </IconButton>
        </div>
      ))}
      <div>
        <Button
          type="button"
          variant="cobalt"
          size="xs"
          onClick={() => onChange([...items, ''])}
        >
          <Plus size={13} />
          <span>{formatCjkSpacing(t('addItem', { item: '' }).trim())}</span>
        </Button>
      </div>
    </div>
  );
}

function KvMapEditor({
  pairs,
  keyPlaceholder,
  valuePlaceholder,
  secretValues,
  onChange,
}: {
  pairs: KvPairDraft[];
  keyPlaceholder?: string;
  valuePlaceholder?: string;
  secretValues: boolean;
  onChange: (next: KvPairDraft[]) => void;
}) {
  const { t } = useTranslation();
  const [revealedIds, setRevealedIds] = useState<Record<string, boolean>>({});
  return (
    <div className="flex flex-col gap-2">
      {pairs.map((pair) => {
        const revealed = Boolean(revealedIds[pair.idKey]);
        return (
          <div key={pair.idKey} className="flex items-center gap-2">
            <div className="w-2/5 min-w-0">
              <TextField
                placeholder={keyPlaceholder ?? t('keyPlaceholder')}
                value={pair.key}
                onChange={(e) =>
                  onChange(
                    pairs.map((p) =>
                      p.idKey === pair.idKey ? { ...p, key: e.target.value } : p,
                    ),
                  )
                }
              />
            </div>
            <div className="min-w-0 flex-1">
              <TextField
                type={secretValues && !revealed ? 'password' : 'text'}
                placeholder={valuePlaceholder ?? t('valuePlaceholder')}
                value={pair.value}
                onChange={(e) =>
                  onChange(
                    pairs.map((p) =>
                      p.idKey === pair.idKey ? { ...p, value: e.target.value } : p,
                    ),
                  )
                }
                trailingIcon={
                  secretValues ? (
                    <IconButton
                      variant="ghost"
                      size="xs"
                      label={revealed ? t('hideSecret') : t('showSecret')}
                      onClick={() =>
                        setRevealedIds((prev) => ({
                          ...prev,
                          [pair.idKey]: !prev[pair.idKey],
                        }))
                      }
                    >
                      {revealed ? <EyeOff size={14} /> : <Eye size={14} />}
                    </IconButton>
                  ) : undefined
                }
              />
            </div>
            <IconButton
              variant="ghost"
              size="xs"
              label={t('removeItem')}
              className="text-muted-foreground hover:text-destructive"
              onClick={() => onChange(pairs.filter((p) => p.idKey !== pair.idKey))}
            >
              <Trash2 size={14} />
            </IconButton>
          </div>
        );
      })}
      <div>
        <Button
          type="button"
          variant="cobalt"
          size="xs"
          onClick={() =>
            onChange([...pairs, { idKey: nextDraftId('kv'), key: '', value: '' }])
          }
        >
          <Plus size={13} />
          <span>{t('addPair')}</span>
        </Button>
      </div>
    </div>
  );
}
