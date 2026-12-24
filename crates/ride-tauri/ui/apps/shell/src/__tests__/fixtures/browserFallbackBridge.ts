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
        module_sync: {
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
        module_sync: {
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
        module_sync: {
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
    async moduleInstallUrl(spec) {
      return { id: spec, version: '0.1.0', enabled: true, pending: [] };
    },
    async moduleInstallBytes() {
      return { id: 'local/module', version: '0.1.0', enabled: true, pending: [] };
    },
    async candidateList() {
      return { sources: [], modules: [] };
    },
    async candidateUpgrade() {
      return { results: [], succeeded: 0, failed: 0 };
    },
    async moduleSetEnabled(id, enabled) {
      return { id, version: '0.1.0', enabled, pending: [] };
    },
    async moduleRemove() {
      return {};
    },
    async moduleVersion() {
      return { client: { version: '0.1.0' }, daemon: null };
    },
    async modulesList() {
      return [];
    },
    async uiModulesList() {
      return [];
    },
    async syncModules() {
      return {
        phase: 'ready',
        module_count: 0,
        ui_module_count: 0,
      };
    },
    async subscribeHostEvents() {},
    async pickModuleArchive() {
      return null;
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
    async mediaResolveUrl(scope, path) {
      return `asset://${encodeURIComponent(scope)}/${path.replace(/^asset:/, '').replace(/^\/+/, '')}`;
    },
  };
}
