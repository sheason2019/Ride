import type { SharedStateMap } from '@ride/sdk';
import type { CentralPrefsSnapshot } from '../../state/hostTypes';
import type { HostBridge } from '../../state/hostBridge';

export function createBrowserFallbackBridge(): HostBridge {
  let state: SharedStateMap = { theme: 'system', locale: 'system' };
  let centralPrefs: CentralPrefsSnapshot = { centrals: [], current: '', token: '' };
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
    async centralsLoad() {
      return { ...centralPrefs };
    },
    async bootStatus() {
      return {
        ready: true,
        connection_ready: true,
        ui_module_count: 0,
        url: centralPrefs.current || 'http://127.0.0.1:17433',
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
        url: centralPrefs.current || 'http://127.0.0.1:17433',
        module_sync: {
          phase: 'ready',
          module_count: 0,
          ui_module_count: 0,
        },
      };
    },
    async centralSwitch(url) {
      const clean = url.trim();
      if (clean) {
        centralPrefs = {
          ...centralPrefs,
          current: clean,
          centrals: [
            { url: clean, token: '', last_used: new Date().toISOString() },
            ...centralPrefs.centrals.filter((d) => d.url !== clean),
          ].slice(0, 10),
        };
      } else {
        centralPrefs = { ...centralPrefs, current: '' };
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
    async centralForget(url) {
      centralPrefs = {
        ...centralPrefs,
        centrals: centralPrefs.centrals.filter((d) => d.url !== url),
      };
      return centralPrefs.centrals;
    },
    async centralReconnect() {},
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
      return { peer: { version: '0.1.0' }, central: null };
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
  };
}
