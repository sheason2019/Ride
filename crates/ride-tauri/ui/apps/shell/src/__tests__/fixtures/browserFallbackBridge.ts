import type { SharedStateMap } from '@ride/sdk';
import type { DaemonPrefsSnapshot } from '../../state/hostTypes';
import type { HostBridge } from '../../state/hostBridge';

export function createBrowserFallbackBridge(): HostBridge {
  let state: SharedStateMap = { theme: 'system', locale: 'system' };
  let daemonPrefs: DaemonPrefsSnapshot = { daemons: [], current: '', token: '' };
  return {
    async stateLoad() {
      return { ...state };
    },
    async statePatch(patch) {
      const next = { ...state };
      for (const [k, v] of Object.entries(patch)) {
        if (v === null) delete next[k];
        else next[k] = v;
      }
      state = next;
      return { ...state };
    },
    async daemonsLoad() {
      return { ...daemonPrefs };
    },
    async bootStatus() {
      return {
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: daemonPrefs.current || 'http://127.0.0.1:17433',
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
        url: daemonPrefs.current || 'http://127.0.0.1:17433',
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
        daemonPrefs = {
          ...daemonPrefs,
          current: clean,
          daemons: [
            { url: clean, token: '', last_used: new Date().toISOString() },
            ...daemonPrefs.daemons.filter((d) => d.url !== clean),
          ].slice(0, 10),
        };
      } else {
        daemonPrefs = { ...daemonPrefs, current: '' };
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
      daemonPrefs = {
        ...daemonPrefs,
        daemons: daemonPrefs.daemons.filter((d) => d.url !== url),
      };
      return daemonPrefs.daemons;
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
