export const CLIENT_RPC_TARGET = {
  target: 'interface:ghcr.io/sheason2019/ride-api/client',
} as const;

export const CLIENT_STREAM_CHANNEL = 'ghcr.io/sheason2019/ride-api/client#stream';

export interface TokenMeter {
  input_tokens: number;
  output_tokens: number;
  cache_read_tokens: number;
  cache_write_tokens: number;
  context_tokens: number;
  context_window?: number | null;
}

export type BadgeTone = 'Muted' | 'Accent' | 'Success' | 'Warning' | 'Error';

export interface I18nLabel {
  lang: string;
  text: string;
}

export interface SlotBadge {
  text?: string | null;
  live_since_ms?: number | null;
  tone: BadgeTone;
}

export interface ToolSection {
  label: string;
  text: string;
  tone: BadgeTone;
}

export interface FoldedPart {
  header: string;
  header_i18n?: I18nLabel[];
  summary?: string | null;
  text: string;
  badges?: SlotBadge[];
}

export interface ChromeSlotItem {
  slot: string;
  text: string;
}

export interface PanelKeyBinding {
  key: string;
  action: string;
  label?: string | null;
  blur: boolean;
}

export interface PanelSlotRow {
  id: string;
  label: string;
  active: boolean;
  status_text: string;
  tone: BadgeTone;
  spinner: boolean;
  badges?: SlotBadge[];
  bindings?: PanelKeyBinding[];
}

export function chromeSlotText(
  slots: ChromeSlotItem[] | undefined,
  name: string,
): string | null {
  if (!slots || slots.length === 0) return null;
  const parts = slots
    .filter((item) => item.slot === name)
    .map((item) => item.text.trim())
    .filter((text) => text.length > 0);
  return parts.length > 0 ? parts.join(' · ') : null;
}

export function resolveI18nLabel(
  defaultLabel: string,
  labels: I18nLabel[] | undefined,
  lang: string,
): string {
  const prefix = (lang || '').split('-')[0]?.toLowerCase() ?? '';
  const hit = labels?.find(
    (entry) => entry.lang.toLowerCase() === prefix && entry.text.trim().length > 0,
  );
  return hit ? hit.text : defaultLabel;
}

export interface AgentView {
  id: string;
  name: string;
  model?: string | null;
  effort?: string | null;
  description?: string | null;
  avatar?: string | null;
  state: unknown;
  usage?: TokenMeter | null;
  busy: boolean;
  interrupted: boolean;
  failed: string | null;
  state_label: string;
  badges?: SlotBadge[];
  status_label: string;
  usage_parts: string[];
  context_label: string | null;
}

export interface ModelView {
  name: string;
  provider: string;
  id: string;
  default: boolean;
  context_length?: number | null;
  max_output_tokens?: number | null;
  input: string[];
  effort: string[];
}

export interface SlashCommand {
  name: string;
  usage: string;
  description: string;
  scope: string;
  action: string;
}

export interface SlashAnswer {
  line: string;
  name: string;
  args: string;
  scope: string | null;
  action: string;
}

export type ConversationMove =
  | { kind: 'whole' }
  | { kind: 'moved'; data: { listing: number; changed: number[] } }
  | { kind: 'live' };

export interface InboxDraft {
  id?: string | null;
  text: string;
  display_text?: string;
  media: string[];
}

export interface LiveState {
  inbox: InboxDraft[];
  busy: boolean;
  state_label: string | null;
  started: boolean;
  row_count: number;
}

export interface ClientSnapshot {
  agents: AgentView[];
  models: ModelView[];
  commands: SlashCommand[];
  chrome_slots?: ChromeSlotItem[];
  panel_rows?: PanelSlotRow[];
  selected: string | null;
  live_state: LiveState;
}

export type ClientStreamPayload =
  | { type: 'agents'; data: AgentView[] }
  | { type: 'models'; data: ModelView[] }
  | { type: 'commands'; data: SlashCommand[] }
  | { type: 'chrome'; data: ChromeSlotItem[] }
  | { type: 'panels'; data: PanelSlotRow[] }
  | {
      type: 'conversation_step';
      selected: string | null;
      step: ConversationMove;
      live: LiveState;
    }
  | { type: 'error'; error: { code?: string; message?: string } };

export type PromptRole = 'User' | 'Assistant' | 'Compaction' | 'Notice' | 'Other';
export type PromptStatus = 'Streaming' | 'Complete' | 'Interrupted';
export type ToolStatus = 'Running' | 'Succeeded' | 'Failed' | 'TimedOut' | 'Unfinished';
export type ToolDisplayStyle = 'Code' | 'Path' | 'Prose';

export interface ContentChatPart {
  Content: {
    text: string;
    image_sizes: Array<{ path: string; width: number; height: number }>;
  };
}

export interface ThinkingChatPart {
  Thinking: {
    text: string;
    ended: boolean;
    badges?: SlotBadge[];
  };
}

export interface ToolChatPart {
  Tool: {
    call_id: string;
    name: string;
    icon?: string | null;
    label?: string | null;
    label_i18n?: I18nLabel[];
    running_label?: string | null;
    running_label_i18n?: I18nLabel[];
    summary?: string | null;
    location?: string | null;
    display_style: ToolDisplayStyle;
    tail_preview: boolean;
    arguments?: string | null;
    media: string[];
    preview?: string | null;
    sections?: ToolSection[];
    badges?: SlotBadge[];
    status: ToolStatus;
  };
}

export interface FoldedChatPart {
  Folded: FoldedPart;
}

export interface VideoChatPart {
  Video: {
    url: string;
    alt: string;
    width?: number | null;
    height?: number | null;
    size?: number | null;
  };
}

export interface FileChatPart {
  File: {
    url: string;
    name: string;
    size?: number | null;
  };
}

export interface NoticeChatPart {
  Notice: 'Interrupted' | { Failed: string };
}

export type ChatPart =
  | ContentChatPart
  | ThinkingChatPart
  | ToolChatPart
  | FoldedChatPart
  | VideoChatPart
  | FileChatPart
  | NoticeChatPart;

export interface PromptView {
  id: string;
  role: PromptRole;
  status: PromptStatus;
  badges?: SlotBadge[];
  images: Array<{ url: string; width?: number | null; height?: number | null }>;
  parts: ChatPart[];
}

export interface ConfigModelSpec {
  id?: string;
  context_length?: number;
  max_output_tokens?: number;
  input?: string[];
  effort?: string[];
}

export interface ConfigProviderSpec {
  apiType?: string;
  authHeader?: string;
  base_url?: string;
  api_key?: string;
  models?: Record<string, ConfigModelSpec>;
}

export interface ConfigDocument {
  model?: string;
  effort?: string;
  providers?: Record<string, ConfigProviderSpec>;
  extensions?: Record<string, unknown>;
  [key: string]: unknown;
}

export const EMPTY_LIVE_STATE: LiveState = {
  inbox: [],
  busy: false,
  state_label: null,
  started: false,
  row_count: 0,
};

export function uint8ArrayToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, i + chunkSize);
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}
