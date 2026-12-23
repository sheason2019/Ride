import { resolveI18nLabel, type I18nMap } from '../shared/types';
export type { I18nMap };

export interface VisibleWhen {
  field: string;
  equals: unknown;
}

export interface SelectOption {
  value: string;
  label: string;
  label_i18n?: I18nMap;
}

export interface ConfigField {
  key: string;
  label: string;
  label_i18n?: I18nMap;
  description?: string | null;
  description_i18n?: I18nMap;
  required?: boolean;
  visible_when?: VisibleWhen | null;
  schema: ConfigNode;
}

export type ConfigNode =
  | { kind: 'object'; fields: ConfigField[] }
  | {
      kind: 'named_map';
      item_label: string;
      item_label_i18n?: I18nMap;
      key_label: string;
      key_label_i18n?: I18nMap;
      key_placeholder?: string | null;
      key_placeholder_i18n?: I18nMap;
      summary_fields?: string[];
      fields: ConfigField[];
    }
  | {
      kind: 'string';
      default?: string | null;
      placeholder?: string | null;
      placeholder_i18n?: I18nMap;
      multiline?: boolean;
      empty_as_null?: boolean;
    }
  | {
      kind: 'secret';
      placeholder?: string | null;
      placeholder_i18n?: I18nMap;
    }
  | {
      kind: 'integer';
      default?: number | null;
      min?: number | null;
      max?: number | null;
      placeholder?: string | null;
    }
  | {
      kind: 'boolean';
      default?: boolean;
    }
  | {
      kind: 'select';
      default?: string | null;
      options: SelectOption[];
    }
  | {
      kind: 'multi_select';
      options: SelectOption[];
    }
  | {
      kind: 'string_list';
      item_placeholder?: string | null;
      item_placeholder_i18n?: I18nMap;
    }
  | {
      kind: 'kv_map';
      key_placeholder?: string | null;
      value_placeholder?: string | null;
      secret_values?: boolean;
    };

export interface ModuleConfigEntry {
  module_id: string;
  section: string;
  title: string;
  title_i18n?: I18nMap;
  description?: string | null;
  description_i18n?: I18nMap;
  icon?: string | null;
  order: number;
  root: ConfigNode;
  value: unknown;
}

export interface ConfigApplyResponse {
  ok: boolean;
  issues: string[];
  value?: unknown;
}

export interface IntegrationModel {
  name: string;
  id: string;
  context_length?: number | null;
  max_output_tokens: number;
  efforts: string[];
  vision: boolean;
}

export interface IntegrationEntry {
  id: string;
  name: string;
  configured: boolean;
  key_hint?: string | null;
  models: IntegrationModel[];
}

export type IntegrationUpdateWire =
  | { action: 'set'; id: string; api_key: string }
  | { action: 'clear'; id: string };

export interface IntegrationsSaveResponse {
  ok: boolean;
  issues: string[];
  integrations: IntegrationEntry[];
}

export interface NamedEntryDraft {
  idKey: string;
  key: string;
  fields: Record<string, unknown>;
}

export interface KvPairDraft {
  idKey: string;
  key: string;
  value: string;
}

let draftSeq = 1;
export function nextDraftId(prefix: string): string {
  draftSeq += 1;
  return `${prefix}-${draftSeq}`;
}

export { formatCjkSpacing } from '@ride/ui';

export const pickSchemaText = resolveI18nLabel;

function defaultForNode(node: ConfigNode, required = false): unknown {
  switch (node.kind) {
    case 'object':
      return objectValueToDraft(node.fields, {});
    case 'named_map':
      return [];
    case 'string':
      return node.default ?? '';
    case 'secret':
      return '';
    case 'integer':
      return node.default !== undefined && node.default !== null ? String(node.default) : '';
    case 'boolean':
      return Boolean(node.default);
    case 'select':
      return node.default ?? (required ? (node.options[0]?.value ?? '') : '');
    case 'multi_select':
      return [];
    case 'string_list':
      return [];
    case 'kv_map':
      return [];
  }
}

export function isFieldVisible(
  field: ConfigField,
  draftObj: Record<string, unknown>,
  siblings: ConfigField[],
): boolean {
  const cond = field.visible_when;
  if (!cond) return true;
  const controller = siblings.find((f) => f.key === cond.field);
  const raw =
    cond.field in draftObj
      ? draftObj[cond.field]
      : controller
        ? defaultForNode(controller.schema, controller.required)
        : undefined;
  const materialized = controller ? draftToValue(controller.schema, raw) : raw;
  return materialized === cond.equals;
}

export function objectValueToDraft(
  fields: ConfigField[],
  rawValue: unknown,
): Record<string, unknown> {
  const src =
    rawValue && typeof rawValue === 'object' && !Array.isArray(rawValue)
      ? (rawValue as Record<string, unknown>)
      : {};
  const declared = new Set(fields.map((f) => f.key));
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(src)) {
    if (!declared.has(k)) {
      out[k] = v;
    }
  }
  for (const field of fields) {
    out[field.key] = fieldValueToDraft(field.schema, src[field.key], field.required);
  }
  return out;
}

export function fieldValueToDraft(
  node: ConfigNode,
  rawValue: unknown,
  required = false,
): unknown {
  switch (node.kind) {
    case 'object':
      return objectValueToDraft(node.fields, rawValue);
    case 'named_map': {
      if (!rawValue || typeof rawValue !== 'object' || Array.isArray(rawValue)) return [];
      return Object.entries(rawValue as Record<string, unknown>).map(([k, v]) => ({
        idKey: nextDraftId('entry'),
        key: k,
        fields: objectValueToDraft(node.fields, v),
      })) satisfies NamedEntryDraft[];
    }
    case 'string':
      return typeof rawValue === 'string' ? rawValue : (node.default ?? '');
    case 'secret':
      return '';
    case 'integer':
      if (typeof rawValue === 'number' && Number.isFinite(rawValue)) return String(rawValue);
      if (typeof rawValue === 'string') return rawValue;
      return node.default !== undefined && node.default !== null ? String(node.default) : '';
    case 'boolean':
      return typeof rawValue === 'boolean' ? rawValue : Boolean(node.default);
    case 'select':
      return typeof rawValue === 'string'
        ? rawValue
        : (node.default ?? (required ? (node.options[0]?.value ?? '') : ''));
    case 'multi_select':
      return Array.isArray(rawValue) ? rawValue.filter((v): v is string => typeof v === 'string') : [];
    case 'string_list':
      return Array.isArray(rawValue) ? rawValue.map((v) => String(v ?? '')) : [];
    case 'kv_map': {
      if (!rawValue || typeof rawValue !== 'object' || Array.isArray(rawValue)) return [];
      return Object.entries(rawValue as Record<string, unknown>).map(([k, v]) => ({
        idKey: nextDraftId('kv'),
        key: k,
        value: String(v ?? ''),
      })) satisfies KvPairDraft[];
    }
  }
}

export function createEmptyNamedEntry(fields: ConfigField[]): NamedEntryDraft {
  return {
    idKey: nextDraftId('entry'),
    key: '',
    fields: objectValueToDraft(fields, {}),
  };
}

export function draftToValue(node: ConfigNode, draft: unknown): unknown {
  switch (node.kind) {
    case 'object': {
      const obj = (draft && typeof draft === 'object' && !Array.isArray(draft)
        ? draft
        : {}) as Record<string, unknown>;
      return draftObjectToJson(node.fields, obj);
    }
    case 'named_map': {
      const entries = Array.isArray(draft) ? (draft as NamedEntryDraft[]) : [];
      const out: Record<string, unknown> = {};
      for (const entry of entries) {
        const key = entry.key.trim();
        out[key] = draftObjectToJson(node.fields, entry.fields);
      }
      return out;
    }
    case 'string': {
      const text = typeof draft === 'string' ? draft : '';
      if (node.empty_as_null && text.trim().length === 0) return null;
      return text;
    }
    case 'secret':
      return typeof draft === 'string' ? draft : '';
    case 'integer': {
      const text = typeof draft === 'string' ? draft.trim() : '';
      if (!text) return null;
      const num = Number(text);
      return Number.isInteger(num) ? num : text;
    }
    case 'boolean':
      return Boolean(draft);
    case 'select':
      return typeof draft === 'string' ? draft : '';
    case 'multi_select':
      return Array.isArray(draft) ? draft : [];
    case 'string_list':
      return Array.isArray(draft)
        ? draft.map((s) => String(s ?? '')).filter((s) => s.trim().length > 0)
        : [];
    case 'kv_map': {
      const pairs = Array.isArray(draft) ? (draft as KvPairDraft[]) : [];
      const out: Record<string, string> = {};
      for (const pair of pairs) {
        const k = pair.key.trim();
        if (k.length > 0) {
          out[k] = pair.value;
        }
      }
      return out;
    }
  }
}

export function draftObjectToJson(
  fields: ConfigField[],
  draftObj: Record<string, unknown>,
): Record<string, unknown> {
  const declared = new Set(fields.map((f) => f.key));
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(draftObj)) {
    if (!declared.has(k)) {
      out[k] = v;
    }
  }
  for (const field of fields) {
    if (!isFieldVisible(field, draftObj, fields)) continue;
    const rawDraft = draftObj[field.key];
    const emitted = draftToValue(field.schema, rawDraft);
    const skip =
      (field.schema.kind === 'string' && field.schema.empty_as_null && emitted === null) ||
      (field.schema.kind === 'secret' && emitted === '') ||
      (field.schema.kind === 'integer' && emitted === null) ||
      (field.schema.kind === 'select' && emitted === '') ||
      (field.schema.kind === 'multi_select' && Array.isArray(emitted) && emitted.length === 0) ||
      (field.schema.kind === 'string_list' && Array.isArray(emitted) && emitted.length === 0) ||
      (field.schema.kind === 'kv_map' &&
        emitted !== null &&
        typeof emitted === 'object' &&
        Object.keys(emitted as Record<string, unknown>).length === 0);
    if (!skip) {
      out[field.key] = emitted;
    }
  }
  return out;
}

export function collectDraftIssues(
  node: ConfigNode,
  draft: unknown,
  pathPrefix = '',
): string[] {
  const issues: string[] = [];
  const label = (name: string) => (pathPrefix ? `${pathPrefix}.${name}` : name);
  switch (node.kind) {
    case 'object': {
      const obj = (draft && typeof draft === 'object' && !Array.isArray(draft)
        ? draft
        : {}) as Record<string, unknown>;
      for (const field of node.fields) {
        if (!isFieldVisible(field, obj, node.fields)) continue;
        issues.push(...collectDraftIssues(field.schema, obj[field.key], label(field.key)));
      }
      break;
    }
    case 'named_map': {
      const entries = Array.isArray(draft) ? (draft as NamedEntryDraft[]) : [];
      const seen = new Set<string>();
      for (const entry of entries) {
        const key = entry.key.trim();
        if (!key) {
          issues.push(`${pathPrefix || node.item_label}: empty ${node.key_label.toLowerCase()}`);
          continue;
        }
        if (seen.has(key)) {
          issues.push(`${pathPrefix || node.item_label}: duplicate key \`${key}\``);
        } else {
          seen.add(key);
        }
        const entryPrefix = label(key);
        for (const field of node.fields) {
          if (!isFieldVisible(field, entry.fields, node.fields)) continue;
          issues.push(
            ...collectDraftIssues(field.schema, entry.fields[field.key], `${entryPrefix}.${field.key}`),
          );
        }
      }
      break;
    }
    case 'kv_map': {
      const pairs = Array.isArray(draft) ? (draft as KvPairDraft[]) : [];
      const seen = new Set<string>();
      for (const pair of pairs) {
        const key = pair.key.trim();
        if (!key) {
          if (pair.value.trim().length > 0) {
            issues.push(`${pathPrefix || 'map'}: empty key`);
          }
          continue;
        }
        if (seen.has(key)) {
          issues.push(`${pathPrefix || 'map'}: duplicate key \`${key}\``);
        } else {
          seen.add(key);
        }
      }
      break;
    }
    default:
      break;
  }
  return issues;
}

export function summarizeNamedEntry(
  entry: NamedEntryDraft,
  summaryFields?: string[],
): string {
  if (!summaryFields || summaryFields.length === 0) return '';
  const parts: string[] = [];
  for (const key of summaryFields) {
    const val = entry.fields[key];
    if (typeof val === 'string' && val.trim().length > 0) {
      parts.push(val.trim());
    }
  }
  return parts.join(' · ');
}
