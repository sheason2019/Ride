import { open, save } from '@tauri-apps/plugin-dialog';
import { hostApi, isTauriEnvironment } from '@ride/sdk';
import type {
  AgentView,
  BootStatus,
  BundleReport,
  BundleView,
  ExtHttpReply,
  HostEventFrame,
  HostFailure,
  LiveState,
  MediaProxyInfo,
  ModelView,
  PrefsSnapshot,
  PromptView,
  SyncedUiModule,
} from '@ride/sdk';

export interface HostBridge {
  prefsLoad(): Promise<PrefsSnapshot>;
  prefsSave(name: string, value: string): Promise<void>;
  bootStart(url?: string | null, token?: string | null): Promise<BootStatus>;
  daemonSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  daemonReconnect?(): Promise<void>;
  daemonForget(url: string): Promise<PrefsSnapshot['daemons']>;
  bundleInstallUrl(spec: string, approve?: string[]): Promise<BundleReport>;
  bundleInstallBytes(bytes: Uint8Array, approve?: string[]): Promise<BundleReport>;
  bundleInstallPath?(path: string, approve?: string[]): Promise<BundleReport>;
  bundleUpgrade?(name: string, approve?: string[]): Promise<BundleReport>;
  bundleSetEnabled(name: string, enabled: boolean, approve?: string[]): Promise<BundleReport>;
  bundleRemove?(name: string, purge?: boolean): Promise<unknown>;
  bundleVersion?(): Promise<{ client: unknown; daemon: unknown }>;
  bundlesList(): Promise<BundleView[]>;
  uiModulesList?(): Promise<SyncedUiModule[]>;
  syncBundles(): Promise<boolean>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  pickBundleZip(): Promise<{ path?: string; bytes?: Uint8Array } | null>;

  // Session & Chat
  select?(agentId: string): Promise<void>;
  unselect?(): Promise<void>;
  selected?(): Promise<string | null>;
  openSubAgent?(agentId: string): Promise<AgentView>;
  rowCount?(): Promise<number>;
  promptAt?(agentId: string, index: number): Promise<PromptView | null>;
  liveState?(): Promise<LiveState>;
  sendChat?(agentId: string, text: string, mediaHandles?: string[]): Promise<void>;
  interrupt?(): Promise<void>;
  compact?(): Promise<void>;
  withdraw?(): Promise<unknown>;
  runSlash?(agentId: string, line: string): Promise<void>;
  resolveSlash?(line: string, selected: number): Promise<string | null>;
  startAgent?(
    name: string,
    model: string | null,
    effort: string | null,
    text: string,
    mediaHandles?: string[],
  ): Promise<AgentView>;
  createAgent?(name: string, model: string | null, effort: string | null): Promise<AgentView>;
  getAgent?(id: string): Promise<AgentView>;
  deleteAgent?(id: string): Promise<string[]>;
  setModel?(model: string): Promise<void>;
  setEffort?(effort: string | null): Promise<void>;

  // Media
  uploadMediaBytes?(scope: string, bytes: Uint8Array): Promise<string>;
  uploadMediaPath?(scope: string, path: string): Promise<string>;
  mediaStreamInfo?(): Promise<MediaProxyInfo | null>;

  // Config & Extensions
  meta?(): Promise<{ efforts: string[]; api_types: string[]; default_api_type: string }>;
  getConfig?(): Promise<unknown>;
  saveConfig?(patch: unknown): Promise<ModelView[]>;
  reloadConfig?(): Promise<{ models: ModelView[]; summary: string }>;
  configIssues?(raw: string): Promise<string[]>;
  exportSettings?(): Promise<string>;
  importSettings?(raw: string): Promise<ModelView[]>;
  pickExportPath?(defaultName: string): Promise<string | null>;
  pickImportFile?(): Promise<string | null>;
  extHttp?<Res = unknown>(
    module: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ): Promise<ExtHttpReply<Res>>;
  moduleExtHttp?<Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    method: string,
    path: string,
    query?: Record<string, string>,
    body?: unknown,
  ): Promise<ExtHttpReply<Res>>;
  moduleRpc?<Res = unknown>(
    callerBundle: string,
    callerModule: string,
    targetBundle: string,
    targetModule: string,
    request: unknown,
    channel?: string | null,
  ): Promise<Res>;
}

const DEFAULT_PREFS: PrefsSnapshot = {
  sidebar: 'shown',
  sidebar_mode: '',
  theme: 'system',
  locale: 'system',
  daemons: [],
  current: '',
  token: '',
};

export function createBrowserFallbackBridge(): HostBridge {
  let prefs = { ...DEFAULT_PREFS };
  let selectedId: string | null = null;
  let configDoc: Record<string, unknown> = { providers: {} };
  return {
    async prefsLoad() {
      return { ...prefs };
    },
    async prefsSave(name, value) {
      if (name === 'theme' && (value === 'system' || value === 'light' || value === 'dark')) {
        prefs = { ...prefs, theme: value };
      } else if (name === 'locale' && (value === 'system' || value === 'en' || value === 'zh')) {
        prefs = { ...prefs, locale: value };
      } else if (name === 'sidebar') {
        prefs = { ...prefs, sidebar: value };
      }
    },
    async bootStart(url) {
      return {
        ready: true,
        engine_ready: false,
        url: url ?? 'http://127.0.0.1:17433',
        selected: selectedId,
        bundle_sync: { phase: 'ready', has_engine: false, module_count: 0 },
      };
    },
    async daemonSwitch(url) {
      const clean = url.trim();
      if (clean) {
        prefs = {
          ...prefs,
          current: clean,
          daemons: [
            { url: clean, token: '', last_used: new Date().toISOString() },
            ...prefs.daemons.filter((d) => d.url !== clean),
          ].slice(0, 10),
        };
      } else {
        prefs = { ...prefs, current: '' };
      }
      return {
        ready: true,
        engine_ready: true,
        url: clean || 'http://127.0.0.1:17433',
        selected: selectedId,
        bundle_sync: { phase: 'ready', has_engine: true, module_count: 1 },
      };
    },
    async daemonForget(url) {
      prefs = {
        ...prefs,
        daemons: prefs.daemons.filter((d) => d.url !== url),
      };
      return prefs.daemons;
    },
    async daemonReconnect() {},
    async bundleInstallUrl(spec) {
      return { name: spec, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleInstallBytes() {
      return { name: 'local-bundle', version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleUpgrade(name) {
      return { name, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleSetEnabled(name, enabled) {
      return { name, version: '0.1.0', enabled, pending: [] };
    },
    async bundleRemove() {
      return {};
    },
    async bundleVersion() {
      return { client: { version: '0.1.0' }, daemon: null };
    },
    async bundlesList() {
      return [];
    },
    async uiModulesList() {
      return [];
    },
    async syncBundles() {
      return false;
    },
    async subscribeHostEvents() {},
    async pickBundleZip() {
      return null;
    },
    async select(agentId) {
      selectedId = agentId;
    },
    async unselect() {
      selectedId = null;
    },
    async selected() {
      return selectedId;
    },
    async rowCount() {
      return 0;
    },
    async promptAt() {
      return null;
    },
    async liveState() {
      return { inbox: [], busy: false, state_label: null, started: false, row_count: 0 };
    },
    async sendChat() {},
    async interrupt() {},
    async compact() {},
    async withdraw() {
      return null;
    },
    async runSlash() {},
    async resolveSlash() {
      return null;
    },
    async startAgent(name, model, effort) {
      selectedId = `agent-${Date.now()}`;
      return {
        id: selectedId,
        name: name || 'Agent',
        model: model ?? '',
        effort,
        state: 'Idle',
        busy: false,
        interrupted: false,
        failed: null,
        state_label: 'Idle',
        time_label: 'now',
        status_label: '',
        usage_parts: [],
        context_label: null,
      };
    },
    async deleteAgent() {
      selectedId = null;
      return [];
    },
    async setModel() {},
    async setEffort() {},
    async uploadMediaBytes(_scope, _bytes) {
      return 'asset:uploads/sample.png';
    },
    async uploadMediaPath(_scope, _path) {
      return 'asset:uploads/sample.png';
    },
    async mediaStreamInfo() {
      return null;
    },
    async meta() {
      return {
        efforts: ['low', 'medium', 'high', 'xhigh', 'max'],
        api_types: ['anthropic', 'openai-responses', 'openai-completions'],
        default_api_type: 'anthropic',
      };
    },
    async getConfig() {
      return configDoc;
    },
    async saveConfig(patch) {
      configDoc = (patch as Record<string, unknown>) ?? configDoc;
      return [];
    },
    async reloadConfig() {
      return { models: [], summary: '0 models' };
    },
    async configIssues() {
      return [];
    },
    async exportSettings() {
      return JSON.stringify(configDoc, null, 2);
    },
    async importSettings(raw) {
      configDoc = JSON.parse(raw) as Record<string, unknown>;
      return [];
    },
    async extHttp() {
      return { status: 404, headers: {}, body: {} as never };
    },
    async moduleExtHttp() {
      return { status: 404, headers: {}, body: {} as never };
    },
    async moduleRpc() {
      return null as never;
    },
  };
}

export function createTauriBridge(): HostBridge {
  return {
    prefsLoad: () => hostApi.prefsLoad(),
    prefsSave: (name, value) => hostApi.prefsSave(name, value),
    bootStart: (url, token) => hostApi.bootStart(url, token),
    daemonSwitch: (url, secret) => hostApi.daemonSwitch(url, secret),
    daemonReconnect: () => hostApi.daemonReconnect(),
    daemonForget: (url) => hostApi.daemonForget(url),
    bundleInstallUrl: (spec, approve) => hostApi.bundleInstallUrl(spec, approve),
    bundleInstallBytes: (bytes, approve) => hostApi.bundleInstallBytes(bytes, approve),
    bundleInstallPath: (path, approve) => hostApi.bundleInstallPath(path, approve),
    bundleUpgrade: (name, approve) => hostApi.bundleUpgrade(name, approve),
    bundleSetEnabled: (name, enabled, approve) => hostApi.bundleSetEnabled(name, enabled, approve),
    bundleRemove: (name, purge) => hostApi.bundleRemove(name, purge),
    bundleVersion: () => hostApi.bundleVersion(),
    bundlesList: () => hostApi.bundlesList(),
    uiModulesList: () => hostApi.uiModulesList(),
    syncBundles: () => hostApi.syncBundles(() => {}),
    subscribeHostEvents: (onFrame) => hostApi.subscribeHostEvents(onFrame),
    async pickBundleZip() {
      const selected = await open({
        multiple: false,
        filters: [{ name: 'Ride Bundle', extensions: ['zip'] }],
      });
      if (!selected || Array.isArray(selected)) return null;
      return { path: selected };
    },
    select: (agentId) => hostApi.select(agentId),
    unselect: () => hostApi.unselect(),
    selected: () => hostApi.selected(),
    openSubAgent: (agentId) => hostApi.openSubAgent(agentId),
    rowCount: () => hostApi.rowCount(),
    promptAt: (agentId, index) => hostApi.promptAt(agentId, index),
    liveState: () => hostApi.liveState(),
    sendChat: (agentId, text, mediaHandles) => hostApi.sendChat(agentId, text, mediaHandles),
    interrupt: () => hostApi.interrupt(),
    compact: () => hostApi.compact(),
    withdraw: () => hostApi.withdraw(),
    runSlash: (agentId, line) => hostApi.runSlash(agentId, line),
    resolveSlash: (line, selected) => hostApi.resolveSlash(line, selected),
    startAgent: (name, model, effort, text, mediaHandles) =>
      hostApi.startAgent(name, model, effort, text, mediaHandles),
    createAgent: (name, model, effort) => hostApi.createAgent(name, model, effort),
    getAgent: (id) => hostApi.getAgent(id),
    deleteAgent: (id) => hostApi.deleteAgent(id),
    setModel: (model) => hostApi.setModel(model),
    setEffort: (effort) => hostApi.setEffort(effort),
    uploadMediaBytes: (scope, bytes) => hostApi.uploadMediaBytes(scope, bytes),
    uploadMediaPath: (scope, path) => hostApi.uploadMediaPath(scope, path),
    mediaStreamInfo: () => hostApi.mediaStreamInfo(),
    meta: () => hostApi.meta(),
    getConfig: () => hostApi.getConfig(),
    saveConfig: (patch) => hostApi.saveConfig(patch),
    reloadConfig: () => hostApi.reloadConfig(),
    configIssues: (raw) => hostApi.configIssues(raw),
    exportSettings: () => hostApi.exportSettings(),
    importSettings: (raw) => hostApi.importSettings(raw),
    async pickExportPath(defaultName) {
      return await save({
        defaultPath: defaultName,
        filters: [{ name: 'JSON', extensions: ['json'] }],
      });
    },
    async pickImportFile() {
      const selected = await open({
        multiple: false,
        filters: [{ name: 'JSON', extensions: ['json'] }],
      });
      if (!selected || Array.isArray(selected)) return null;
      return selected;
    },
    extHttp: (module, method, path, query, body) =>
      hostApi.extHttp(module, method, path, query, body),
    moduleExtHttp: (
      callerBundle,
      callerModule,
      targetBundle,
      targetModule,
      method,
      path,
      query,
      body,
    ) =>
      hostApi.moduleExtHttp(
        callerBundle,
        callerModule,
        targetBundle,
        targetModule,
        method,
        path,
        query,
        body,
      ),
    moduleRpc: (callerBundle, callerModule, targetBundle, targetModule, request, channel) =>
      hostApi.moduleRpc(callerBundle, callerModule, targetBundle, targetModule, request, channel),
  };
}

export function getDefaultHostBridge(): HostBridge {
  return isTauriEnvironment() ? createTauriBridge() : createBrowserFallbackBridge();
}

export function asHostFailure(err: unknown): HostFailure {
  if (typeof err === 'object' && err !== null && 'code' in err && 'message' in err) {
    return err as HostFailure;
  }
  if (err instanceof Error) {
    return { code: 'internal', message: err.message };
  }
  return { code: 'internal', message: String(err) };
}
