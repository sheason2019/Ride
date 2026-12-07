import { useEffect, useRef, useState } from 'react';
import * as React from 'react';
import * as ReactDOM from 'react-dom/client';
import * as jsxRuntime from 'react/jsx-runtime';
import * as RideTokens from '@ride/tokens';
import * as RideUi from '@ride/ui';
import {
  entryRelToAssets,
  modAssetUrl,
  registerSharedRuntime,
  type RideModuleSdk,
  type SyncedUiModule,
} from '@ride/sdk';
import { Card, ProgressRing } from '@ride/ui';

export interface LoadedEsmModule {
  mount: (container: HTMLElement, sdk: RideModuleSdk) => void | (() => void);
}

export interface L1ModuleHostProps {
  mod: SyncedUiModule;
  sdk: RideModuleSdk;
  subPath?: string;
  loadModule?: (url: string) => Promise<LoadedEsmModule>;
}

export function resolveModuleEntryUrl(mod: SyncedUiModule): string {
  const isDev = Boolean((import.meta as { env?: { DEV?: boolean } }).env?.DEV);
  if (isDev && mod.ui.dev_url) {
    return mod.ui.dev_url;
  }
  const rel = entryRelToAssets(mod.ui.assets, mod.ui.entry);
  return modAssetUrl(mod.bundle, mod.module, rel);
}

export function L1ModuleHost({ mod, sdk, subPath, loadModule }: L1ModuleHostProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);

  const sdkRef = useRef(sdk);
  sdkRef.current = sdk;

  useEffect(() => {
    registerSharedRuntime({
      React,
      ReactDOM,
      jsxRuntime,
      ui: RideUi,
      tokens: RideTokens,
    });
  }, []);

  useEffect(() => {
    let active = true;
    let cleanup: void | (() => void);
    const el = containerRef.current;
    if (!el) return;

    if (subPath) {
      sdkRef.current.navigation.pushSubPath(subPath);
    }

    const entryUrl = resolveModuleEntryUrl(mod);
    setLoading(true);
    setError(null);

    const load = async () => {
      try {
        const loaded = loadModule
          ? await loadModule(entryUrl)
          : ((await import(/* @vite-ignore */ entryUrl)) as LoadedEsmModule);
        if (!active) return;
        if (typeof loaded?.mount !== 'function') {
          throw new Error(`Module ${mod.module} entry does not export mount(container, sdk)`);
        }
        el.innerHTML = '';
        cleanup = loaded.mount(el, sdkRef.current);
        setLoading(false);
      } catch (err) {
        if (!active) return;
        setLoading(false);
        setError(err instanceof Error ? err.message : String(err));
      }
    };

    void load();

    return () => {
      active = false;
      try {
        cleanup?.();
      } catch {
        // Ignore teardown errors from unloaded module
      }
      el.innerHTML = '';
    };
  }, [mod.bundle, mod.module, mod.version, mod.ui.entry, mod.ui.dev_url, subPath, loadModule]);

  if (error) {
    return (
      <Card variant="outlined" data-testid="l1-module-error">
        <div style={{ color: 'var(--md-sys-color-error)', fontWeight: 500, marginBottom: '4px' }}>
          {mod.module}
        </div>
        <div style={{ fontSize: 'var(--md-sys-typescale-body-small-size)', color: 'var(--md-sys-color-on-surface-variant)' }}>
          {error}
        </div>
      </Card>
    );
  }

  return (
    <div style={{ position: 'relative', flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column' }}>
      {loading && (
        <div
          data-testid="l1-module-loading"
          style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', padding: '24px' }}
        >
          <ProgressRing size={24} />
        </div>
      )}
      <div
        ref={containerRef}
        data-testid={`l1-module-root-${mod.module}`}
        className="ride-l1-module-host"
        style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column' }}
      />
    </div>
  );
}
