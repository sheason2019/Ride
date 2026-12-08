import type { ResolvedThemeMode, ThemePreference } from '@ride/tokens';

export interface HostFailure {
  code: string;
  message: string;
  status?: number | null;
  detail?: string | null;
}

export interface DaemonEntry {
  url: string;
  token: string;
  last_used: string;
}

export interface PrefsSnapshot {
  sidebar: string;
  sidebar_mode: string;
  theme: ThemePreference | '';
  locale: 'system' | 'en' | 'zh' | '';
  daemons: DaemonEntry[];
  current: string;
  token: string;
}

export interface BootStatus {
  ready: boolean;
  connection_ready?: boolean;
  engine_ready: boolean;
  ui_module_count?: number;
  url: string;
  selected: string | null;
  bundle_sync: BundleSyncState;
}

export type ConnectionState =
  | { phase: 'disconnected' }
  | { phase: 'connecting' }
  | { phase: 'syncing' }
  | {
      phase: 'connected';
      module_count: number;
      client_module_count: number;
      ui_module_count: number;
    }
  | { phase: 'error'; message: string };

export interface MediaProxyInfo {
  base_url: string;
  token: string;
}

export interface SystemInsets {
  top: number;
  right: number;
  bottom: number;
  left: number;
  ime: number;
}

export type BundleSyncState =
  | { phase: 'connecting' }
  | { phase: 'fetching_manifest' }
  | {
      phase: 'downloading';
      completed: number;
      total: number;
      current: string;
      bytes_done: number;
      bytes_total: number;
    }
  | {
      phase: 'mounting';
      completed: number;
      total: number;
      current: string;
    }
  | {
      phase: 'ready';
      has_engine?: boolean;
      module_count: number;
      ui_module_count?: number;
    }
  | {
      phase: 'error';
      message: string;
    };

export interface BundleView {
  name: string;
  version: string;
  enabled: boolean;
  declared: string[];
  approved: string[];
  pending: string[];
  modules: string[];
  essential: boolean;
  order: number;
  source: unknown;
  installed_at: string;
  last_error: string | null;
}

export interface BundleReport {
  name: string;
  version: string;
  enabled: boolean;
  pending: string[];
  warnings?: string[];
}

export type ModuleUiTrust = 'trusted' | 'sandboxed';
export type ModuleUiMode = 'esm' | 'iframe';
export type ModuleUiPlacement =
  | 'sidebar'
  | 'agent_action'
  | 'settings_tab'
  | 'slot'
  | 'hidden';

export interface ModuleUiRoute {
  path: string;
  title: string;
  title_i18n?: Record<string, string> | null;
  placement: ModuleUiPlacement;
  icon?: string | null;
  order?: number;
  is_default?: boolean;
}

export interface ModuleUiSlot {
  slot_id: string;
  title: string;
  title_i18n?: Record<string, string> | null;
  icon?: string | null;
  route: string;
  order?: number;
}

export interface ModuleUiManifest {
  trust: ModuleUiTrust;
  mode: ModuleUiMode;
  assets: string;
  entry: string;
  routes: ModuleUiRoute[];
  slots?: ModuleUiSlot[];
  shared_context_topics?: string[];
  capabilities: string[];
  dev_url?: string | null;
}

export interface SyncedUiModule {
  bundle: string;
  version: string;
  module: string;
  ui: ModuleUiManifest;
  ui_sha256?: string | null;
  cache_dir?: string | null;
}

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

export type HostEventFrame =
  | { type: 'agents'; data: AgentView[] | null }
  | { type: 'models'; data: ModelView[] | null }
  | { type: 'commands'; data: SlashCommand[] }
  | { type: 'bundles'; data: BundleView[] | null }
  | { type: 'bundle_sync'; data: BundleSyncState }
  | { type: 'connection_state'; data: ConnectionState }
  | { type: 'ui_modules'; data: SyncedUiModule[] }
  | { type: 'engine_ready'; data: boolean }
  | { type: 'conversation_step'; step: ConversationMove; live: LiveState }
  | { type: 'error'; error: HostFailure }
  | { type: 'stream_end'; reason: string };

export interface ExtHttpReply<Res = unknown> {
  status: number;
  headers: Record<string, string>;
  body: Res;
}

export interface RideThemeSnapshot {
  mode: ResolvedThemeMode;
  tokens: Record<string, string>;
}

export interface RideModuleContext {
  agentId: string | null;
  daemonUrl: string;
  engineReady: boolean;
}

export interface PickedFileMeta {
  path: string;
  name: string;
}

export type PlatformName = 'macos' | 'windows' | 'linux' | 'ios' | 'android';

export interface RideModuleSdk {
  ext: {
    http<Res = unknown>(opts: {
      bundle?: string;
      module?: string;
      method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
      path: string;
      query?: Record<string, string>;
      body?: unknown;
    }): Promise<ExtHttpReply<Res>>;
  };
  context: {
    get(): Promise<RideModuleContext>;
    subscribe(cb: (ctx: RideModuleContext) => void): () => void;
  };
  theme: {
    getSnapshot(): RideThemeSnapshot;
    onChange(cb: (snapshot: RideThemeSnapshot) => void): () => void;
  };
  navigation: {
    getSubPath(): string;
    pushSubPath(subPath: string): void;
    navigateApp(targetRoute: string): Promise<void>;
    goBack(): Promise<void>;
  };
  ui: {
    toast(message: string, severity?: 'info' | 'success' | 'warning' | 'error'): void;
    copyText(text: string): Promise<void>;
    openUrl(url: string): Promise<void>;
    pickFiles(opts?: { multiple?: boolean; accept?: string[] }): Promise<PickedFileMeta[]>;
  };
  layout: {
    getSafeAreaInsets(): { top: number; right: number; bottom: number; left: number };
    getPlatform(): PlatformName;
    getLocale(): string;
  };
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
