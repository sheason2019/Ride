import type { BootStatus, HostEventFrame } from '@ride/sdk';

export interface AgentView {
  id: string;
  name: string;
  model: string;
  effort?: string | null;
  description?: string | null;
  avatar?: string | null;
  parent_id?: string | null;
  state: unknown;
  seen_at?: string | null;
  usage?: unknown;
  busy: boolean;
  interrupted: boolean;
  failed: string | null;
  state_label: string;
  time_label: string;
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

export type ConversationMove =
  | { kind: 'whole' }
  | { kind: 'moved'; data: { listing: number; changed: number[] } }
  | { kind: 'live' };

export interface LiveState {
  inbox: Array<{ text: string; media: string[] }>;
  busy: boolean;
  state_label: string | null;
  started: boolean;
  row_count: number;
}

export type PromptRole = 'User' | 'Assistant' | 'Report' | 'Compaction' | 'Notice' | 'Other';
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
    started_at?: string | null;
    ended_at?: string | null;
    ended: boolean;
  };
}

export interface ToolChatPart {
  Tool: {
    call_id: string;
    name: string;
    verb?: string | null;
    summary?: string | null;
    location?: string | null;
    display_style: ToolDisplayStyle;
    tail_preview: boolean;
    arguments?: string | null;
    media: string[];
    output?: string | null;
    stderr?: string | null;
    exit_code?: number | null;
    status: ToolStatus;
    started_at?: string | null;
    elapsed_ms?: number | null;
  };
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
  | VideoChatPart
  | FileChatPart
  | NoticeChatPart;

export interface PromptView {
  id: string;
  role: PromptRole;
  status: PromptStatus;
  sender?: { label: string; sent_at?: string | null } | null;
  images: Array<{ url: string; width?: number | null; height?: number | null }>;
  parts: ChatPart[];
}

export interface PersonaState {
  text: string;
  updated_at: string;
}

export interface AgentSelf {
  agent_id: string;
  name: string;
  description?: string | null;
  avatar?: string | null;
  persona?: PersonaState | null;
}

export interface MachineEntry {
  id: string;
  name?: string | null;
  host?: string | null;
  os?: string | null;
  arch?: string | null;
  status?: string | null;
  online?: boolean;
  last_seen?: string | null;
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

export interface LegacyBootStatus extends BootStatus {
  engine_ready?: boolean;
  selected?: string | null;
}

export type LegacyHostEventFrame =
  | HostEventFrame
  | { type: 'agents'; data: AgentView[] | null }
  | { type: 'models'; data: ModelView[] | null }
  | { type: 'commands'; data: SlashCommand[] }
  | { type: 'engine_ready'; data: boolean }
  | { type: 'conversation_step'; step: ConversationMove; live: LiveState };
