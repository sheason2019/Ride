import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import * as rideSdk from '@ride/sdk';
import {
  createSandboxClientSdk,
  type RideModuleContext,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { attachSandboxChannel } from '../microfrontends/sandboxChannel';
import { SandboxLruPool } from '../microfrontends/sandboxPool';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import type { SyncedUiModule } from '../state/hostApi';

function makeContext(overrides: Partial<RideModuleContext> = {}): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: {
      id: 'local/notes',
      storageKey: 'local_notes',
    },
    routePath: '/notes',
    routeParams: { agentId: 'agent-1' },
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
    ...overrides,
  };
}

function makeTheme(mode: 'light' | 'dark', nativeVibrancy = false): RideThemeSnapshot {
  return { mode, nativeVibrancy };
}

function makeSandboxMod(module: string): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: module,
    version: '0.1.0',
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      routes: [{ path: `/${module}`, title: module, placement: 'sidebar', icon: null }],
    },
    ui_sha256: `sha-${module}`,
    assets_base_url: `http://${module}.localhost:17433`,
  };
}

describe('Cross-Origin Module Frame Host & Thin @ride/sdk Shell Bridge', () => {
  it('syncs theme, context, and host bridge calls over MessageChannel without DOM mutations', async () => {
    let transferredPort: MessagePort | null = null;
    const fakeIframe = {
      contentWindow: {
        postMessage: vi.fn((data: unknown, _targetOrigin: string, transfer?: Transferable[]) => {
          transferredPort = (transfer?.[0] as MessagePort) ?? null;
          window.dispatchEvent(
            new MessageEvent('message', {
              data,
              ports: transferredPort ? [transferredPort] : [],
            }),
          );
        }),
      },
    } as unknown as HTMLIFrameElement;

    const onRequest = vi.fn().mockResolvedValue(makeContext({ nativeVibrancy: true }));
    const sdkPromise = createSandboxClientSdk();

    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes',
      themeSnapshot: makeTheme('light', true),
      context: makeContext({ nativeVibrancy: true }),
      platform: 'macos',
      onRequest,
    });

    const clientSdk = await sdkPromise;
    expect(clientSdk.theme.getSnapshot()).toMatchObject(makeTheme('light', true));
    expect(document.documentElement.getAttribute('data-theme')).toBeNull();
    expect(document.documentElement.dataset.nativeVibrancy).toBeUndefined();

    await expect(clientSdk.context.get()).resolves.toMatchObject({ nativeVibrancy: true });
    expect(onRequest).toHaveBeenCalledTimes(1);

    // Structured Failure objects reject with `.message` instead of "[object Object]".
    onRequest.mockRejectedValueOnce({ code: 'internal', message: 'host bridge failed' });
    await expect(clientSdk.context.get()).rejects.toThrow('host bridge failed');

    const themeSpy = vi.fn();
    clientSdk.theme.onChange(themeSpy);
    channel.pushTheme(makeTheme('dark', false));
    await waitFor(() => {
      expect(themeSpy).toHaveBeenCalledWith(makeTheme('dark', false));
    });
    expect(clientSdk.theme.getSnapshot()).toMatchObject(makeTheme('dark', false));
    expect(document.documentElement.getAttribute('data-theme')).toBeNull();

    channel.dispose();
  });

  it('evicts least-recently-used entries in SandboxLruPool and preserves subPath', () => {
    const evictedKeys: string[] = [];
    const pool = new SandboxLruPool<string>(2, (entry) => evictedKeys.push(entry.key));

    pool.put('a/one', 'slot-1', '/tab-a');
    pool.put('b/two', 'slot-2', '/tab-b');
    expect(pool.get('a/one')?.subPath).toBe('/tab-a');

    pool.put('c/three', 'slot-3', '/tab-c');
    expect(evictedKeys).toEqual(['b/two']);
    expect(pool.keys()).toEqual(['a/one', 'c/three']);

    pool.setMaxSize(1);
    expect(evictedKeys).toEqual(['b/two', 'a/one']);
    expect(pool.keys()).toEqual(['c/three']);
  });

  it('mounts cross-origin module iframes without legacy sandbox attribute and enforces compact LRU=2', async () => {
    const ctx = makeContext();
    const modA = makeSandboxMod('mod-a');
    const modB = makeSandboxMod('mod-b');
    const modC = makeSandboxMod('mod-c');

    const { rerender } = render(
      <L2SandboxHost
        mod={modA}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );

    const frameA = screen.getByTestId('l2-sandbox-iframe-mod-a') as HTMLIFrameElement;
    expect(frameA.getAttribute('sandbox')).toBeNull();
    expect(frameA.getAttribute('allow')).toBe('clipboard-write');
    expect(frameA.getAttribute('src')).toBe('http://mod-a.localhost:17433/index.html?v=sha-mod-a');
    expect(frameA.style.backgroundColor).toBe('transparent');
    fireEvent.load(frameA);

    rerender(
      <L2SandboxHost
        mod={modB}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );
    expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBeInTheDocument();
    expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();

    rerender(
      <L2SandboxHost
        mod={modC}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-a')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();
    expect(screen.getByTestId('l2-sandbox-iframe-mod-c')).toBeInTheDocument();
  });

  it('connects cross-origin iframe to host shell context, navigation, and shared state', async () => {
    const statePatch = vi.fn().mockResolvedValue({ theme: 'dark' });
    const notesMod: SyncedUiModule = {
      id: 'local/esm-notes',
      storage_key: 'esm-notes',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        routes: [{ path: '/notes', title: 'Notes', placement: 'sidebar', order: 30 }],
      },
      ui_sha256: 'abc',
      assets_base_url: 'http://esm-notes.localhost:17433',
    };

    render(
      <L2SandboxHost
        mod={notesMod}
        host={{ statePatch }}
        context={makeContext({
          moduleIdentity: {
            id: 'local/esm-notes',
            storageKey: 'esm-notes',
          },
        })}
        themeSnapshot={makeTheme('light')}
        isCompact={false}
      />,
    );

    const iframe = screen.getByTestId('l2-sandbox-iframe-esm-notes') as HTMLIFrameElement;
    expect(iframe.getAttribute('sandbox')).toBeNull();
    expect(iframe.getAttribute('src')).toBe('http://esm-notes.localhost:17433/index.html?v=abc');

    const guestSdkPromise = createSandboxClientSdk();
    Object.defineProperty(iframe, 'contentWindow', {
      configurable: true,
      value: {
        postMessage: (data: unknown, _origin: string, transfer?: Transferable[]) => {
          window.dispatchEvent(
            new MessageEvent('message', {
              data,
              ports: transfer?.[0] ? [transfer[0] as MessagePort] : [],
            }),
          );
        },
      },
    });
    fireEvent.load(iframe);
    const guestSdk = await guestSdkPromise;

    await expect(guestSdk.context.get()).resolves.toMatchObject({
      routeParams: { agentId: 'agent-1' },
    });
    await expect(guestSdk.navigation.getState?.()).resolves.toMatchObject({
      activeAppPath: '/',
    });
    await guestSdk.state?.set('theme', 'dark');
    expect(statePatch).toHaveBeenCalledWith('local/esm-notes', { theme: 'dark' });
  });

  it('keeps @ride/sdk zero-dependency and free of host-only or legacy data-proxy exports', () => {
    const sdkPkgPath = path.resolve(import.meta.dirname, '../../../../packages/sdk/package.json');
    const sdkPkg = JSON.parse(fs.readFileSync(sdkPkgPath, 'utf8')) as {
      dependencies?: Record<string, string>;
    };
    expect(sdkPkg.dependencies).toBeUndefined();
    for (const forbidden of [
      'hostApi',
      'isTauriEnvironment',
      'decodeHostEventPayload',
      'attachSandboxChannel',
      'formatSandboxError',
      'SandboxLruPool',
      'entryRelToAssets',
      'isAllowedRemoteUiUrl',
      'resolveL2ModuleEntry',
      'isCapabilityAllowed',
      'resolveMediaAssetUrl',
    ]) {
      expect(forbidden in rideSdk).toBe(false);
    }
  });
});
