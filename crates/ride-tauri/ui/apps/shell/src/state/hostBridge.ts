import { open } from '@tauri-apps/plugin-dialog';
import { hostApi, isTauriEnvironment } from '@ride/sdk';
import type {
  BootStatus,
  BundleReport,
  BundleView,
  HostEventFrame,
  HostFailure,
  PrefsSnapshot,
} from '@ride/sdk';

export interface HostBridge {
  prefsLoad(): Promise<PrefsSnapshot>;
  prefsSave(name: string, value: string): Promise<void>;
  bootStart(url?: string | null, token?: string | null): Promise<BootStatus>;
  daemonSwitch(url: string, secret?: string | null): Promise<BootStatus>;
  daemonForget(url: string): Promise<PrefsSnapshot['daemons']>;
  bundleInstallUrl(spec: string, approve?: string[]): Promise<BundleReport>;
  bundleInstallBytes(bytes: Uint8Array, approve?: string[]): Promise<BundleReport>;
  bundleInstallPath?(path: string, approve?: string[]): Promise<BundleReport>;
  bundleSetEnabled(name: string, enabled: boolean, approve?: string[]): Promise<BundleReport>;
  bundlesList(): Promise<BundleView[]>;
  syncBundles(): Promise<boolean>;
  subscribeHostEvents(onFrame: (frame: HostEventFrame) => void): Promise<void>;
  pickBundleZip(): Promise<{ path?: string; bytes?: Uint8Array } | null>;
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
        selected: null,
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
        selected: null,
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
    async bundleInstallUrl(spec) {
      return { name: spec, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleInstallBytes() {
      return { name: 'local-bundle', version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleSetEnabled(name, enabled) {
      return { name, version: '0.1.0', enabled, pending: [] };
    },
    async bundlesList() {
      return [];
    },
    async syncBundles() {
      return false;
    },
    async subscribeHostEvents() {},
    async pickBundleZip() {
      return null;
    },
  };
}

export function createTauriBridge(): HostBridge {
  return {
    prefsLoad: () => hostApi.prefsLoad(),
    prefsSave: (name, value) => hostApi.prefsSave(name, value),
    bootStart: (url, token) => hostApi.bootStart(url, token),
    daemonSwitch: (url, secret) => hostApi.daemonSwitch(url, secret),
    daemonForget: (url) => hostApi.daemonForget(url),
    bundleInstallUrl: (spec, approve) => hostApi.bundleInstallUrl(spec, approve),
    bundleInstallBytes: (bytes, approve) => hostApi.bundleInstallBytes(bytes, approve),
    bundleInstallPath: (path, approve) => hostApi.bundleInstallPath(path, approve),
    bundleSetEnabled: (name, enabled, approve) => hostApi.bundleSetEnabled(name, enabled, approve),
    bundlesList: () => hostApi.bundlesList(),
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
