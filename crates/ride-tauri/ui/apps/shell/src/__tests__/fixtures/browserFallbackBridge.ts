import type { PrefsSnapshot } from '../../state/hostTypes';
import type { HostBridge } from '../../state/hostBridge';

const DEFAULT_PREFS: PrefsSnapshot = {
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
      }
    },
    async bootStatus() {
      return {
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: prefs.current || 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'ready',
          module_count: 0,
          ui_module_count: 0,
        },
      };
    },
    async bootRetry() {
      return {
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: prefs.current || 'http://127.0.0.1:17433',
        bundle_sync: {
          phase: 'ready',
          module_count: 0,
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
      return { id: spec, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleInstallBytes() {
      return { id: 'local/bundle', version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleUpgrade(id) {
      return { id, version: '0.1.0', enabled: true, pending: [] };
    },
    async bundleSetEnabled(id, enabled) {
      return { id, version: '0.1.0', enabled, pending: [] };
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
        ui_module_count: 0,
      };
    },
    async subscribeHostEvents() {},
    async pickBundleArchive() {
      return null;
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
    async mediaStreamInfo() {
      return null;
    },
  };
}
