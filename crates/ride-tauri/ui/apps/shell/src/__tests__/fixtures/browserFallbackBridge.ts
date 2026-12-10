import type { PrefsSnapshot } from '@ride/sdk';
import type { HostBridge } from '../../state/hostBridge';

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
  const moduleStores = new Map<string, Map<string, string>>();
  const getStore = (bundle: string, mod: string) => {
    const scope = `${bundle}/${mod}`;
    let map = moduleStores.get(scope);
    if (!map) {
      map = new Map<string, string>();
      moduleStores.set(scope, map);
    }
    return map;
  };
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
        connection_ready: true,
        ui_module_count: 0,
        url: url ?? 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'ready',
          module_count: 0,
          client_module_count: 0,
          ui_module_count: 0,
        },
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
        connection_ready: true,
        ui_module_count: 0,
        url: clean || 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'ready',
          module_count: 1,
          client_module_count: 0,
          ui_module_count: 0,
        },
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
      return {
        phase: 'ready',
        module_count: 0,
        client_module_count: 0,
        ui_module_count: 0,
      };
    },
    async subscribeHostEvents() {},
    async pickBundleArchive() {
      return null;
    },
    async pickFiles() {
      return [];
    },
    async moduleExtHttp() {
      return { status: 404, headers: {}, body: {} as never };
    },
    async moduleRpc() {
      return null as never;
    },
    async moduleStreamSubscribe() {
      return 'noop-stream';
    },
    async moduleStreamUnsubscribe() {
      return false;
    },
    async moduleStorageGet(bundle, mod, key) {
      return getStore(bundle, mod).get(key) ?? null;
    },
    async moduleStorageSet(bundle, mod, key, value) {
      getStore(bundle, mod).set(key, value);
    },
    async moduleStorageRemove(bundle, mod, key) {
      getStore(bundle, mod).delete(key);
    },
    async moduleStorageKeys(bundle, mod) {
      return Array.from(getStore(bundle, mod).keys());
    },
    async uploadMediaPath() {
      return 'asset:uploads/sample.png';
    },
    async mediaSize() {
      return null;
    },
    async mediaStreamInfo() {
      return null;
    },
  };
}
