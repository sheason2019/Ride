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
  engine_ready: boolean;
  url: string;
  selected: string | null;
  bundle_sync: BundleSyncState;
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
      has_engine: boolean;
      module_count: number;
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

export interface PromptView {
  id: string;
  role: string;
  sender?: { label: string; sent_at?: string | null } | null;
  images: Array<{ url: string; width?: number | null; height?: number | null }>;
  parts: unknown[];
}

export type HostEventFrame =
  | { type: 'agents'; data: AgentView[] | null }
  | { type: 'models'; data: ModelView[] | null }
  | { type: 'commands'; data: SlashCommand[] }
  | { type: 'bundles'; data: BundleView[] | null }
  | { type: 'bundle_sync'; data: BundleSyncState }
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
