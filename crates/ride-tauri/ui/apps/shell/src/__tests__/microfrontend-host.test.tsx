import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import * as rideSdk from '@ride/sdk';
import {
  createSandboxClientSdk,
  isCapabilityAllowed,
  type RideModuleContext,
  type RideModuleSdk,
  type RideThemeSnapshot,
} from '@ride/sdk';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import { attachSandboxChannel } from '../microfrontends/sandboxChannel';
import { SandboxLruPool } from '../microfrontends/sandboxPool';
import type { L2HostAdapter } from '../microfrontends/SandboxPoolManager';
import type { SyncedUiModule } from '../state/hostTypes';

function makeTheme(mode: 'light' | 'dark' = 'light', nativeVibrancy = false): RideThemeSnapshot {
  return {
    mode,
    nativeVibrancy,
  };
}

function makeContext(overrides: Partial<RideModuleContext> = {}): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: { id: 'local/notes', storageKey: 'local_notes' },
    routePath: '/',
    routeParams: { agentId: 'agent-1' },
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
    ...overrides,
  };
}

function makeSandboxMod(module: string, capabilities: string[]): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: module,
    version: '0.1.0',
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      capabilities,
      routes: [{ path: `/${module}`, title: module, placement: 'sidebar', icon: null }],
    },
    ui_sha256: `sha-${module}`,
    assets_base_url: `http://127.0.0.1:17433/mods/ticket-1/${module}`,
  };
}

describe('Microfrontend Uniform L2 Loader & @ride/sdk Sandbox Gateway', () => {
  it('enforces capability allowlist over MessageChannel and rejects unauthorized RPCs', async () => {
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

    const onRequest = vi.fn().mockResolvedValue({ status: 200, body: { ok: true } });
    const sdkPromise = createSandboxClientSdk();

    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes',
      capabilities: ['context.read', 'rpc:local/notes'],
      themeSnapshot: makeTheme('light', true),
      context: makeContext({ nativeVibrancy: true }),
      platform: 'macos',
      onRequest,
    });

    const clientSdk = await sdkPromise;
    expect(clientSdk.theme.getSnapshot()).toMatchObject(makeTheme('light', true));
    expect(document.documentElement.getAttribute('data-theme')).toBeNull();
    expect(document.documentElement.dataset.nativeVibrancy).toBeUndefined();

    const allowedReply = await clientSdk.rpc.call({
      target: 'local/notes',
      request: { op: 'list' },
    });
    expect(allowedReply).toEqual({ status: 200, body: { ok: true } });
    expect(onRequest).toHaveBeenCalledTimes(1);

    await expect(
      clientSdk.rpc.call({ target: 'local/machines', request: { op: 'list' } }),
    ).rejects.toThrow(/capability denied \(rpc:local\/machines\)/);
    expect(onRequest).toHaveBeenCalledTimes(1);

    // Structured Failure objects reject with `.message` instead of "[object Object]".
    onRequest.mockRejectedValueOnce({ code: 'internal', message: 'provider route failed' });
    await expect(
      clientSdk.rpc.call({ target: 'local/notes', request: { op: 'meta' } }),
    ).rejects.toThrow('provider route failed');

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

  it('mounts L2SandboxHost iframe with sandbox allowlist (never allow-same-origin) and enforces compact LRU=2', async () => {
    const ctx = makeContext();
    const modA = makeSandboxMod('mod-a', ['context.read']);
    const modB = makeSandboxMod('mod-b', ['context.read']);
    const modC = makeSandboxMod('mod-c', ['context.read']);

    const { rerender } = render(
      <L2SandboxHost
        mod={modA}
        context={ctx}
        themeSnapshot={makeTheme('light')}
        isCompact={true}
      />,
    );

    const frameA = screen.getByTestId('l2-sandbox-iframe-mod-a') as HTMLIFrameElement;
    expect(frameA.getAttribute('sandbox')).toBe(
      'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox',
    );
    expect(frameA.getAttribute('allow')).toBe('clipboard-write');
    expect(frameA.getAttribute('sandbox')).not.toContain('allow-same-origin');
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

  it('mounts iframe modules inside L2 sandbox and executes module:rpc over MessageChannel', async () => {
    const user = userEvent.setup();
    let stored = { text: 'Initial note' };

    const moduleRpc = vi
      .fn()
      .mockImplementation(
        async (
          _caller: string,
          _target: string,
          request: { op?: string; text?: string },
        ) => {
          if (request?.op === 'get') {
            return stored;
          }
          if (request?.op === 'put') {
            stored = { text: String(request.text ?? '') };
            return stored;
          }
          return { error: 'not found' };
        },
      );

    const notesMod: SyncedUiModule = {
      id: 'local/esm-notes',
      storage_key: 'esm-notes',
      version: '0.1.0',
      ui: {
        assets: 'ui',
        entry: 'ui/index.html',
        capabilities: ['context.read', 'rpc:self'],
        routes: [{ path: '/notes', title: 'Notes', placement: 'sidebar', order: 30 }],
      },
      ui_sha256: 'abc',
      assets_base_url: 'http://127.0.0.1:17433/mods/ticket-1/esm-notes',
    };

    const guestMount = (container: HTMLElement, sdk: RideModuleSdk) => {
      const textEl = document.createElement('div');
      textEl.dataset.testid = 'esm-note-text';
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.dataset.testid = 'esm-note-save-btn';
      btn.textContent = 'Save';
      btn.addEventListener('click', () => {
        void sdk.rpc
          .call<{ text: string }>({
            target: 'self',
            request: { op: 'put', text: 'Updated note' },
          })
          .then((res) => {
            textEl.textContent = res.text;
          });
      });
      container.append(textEl, btn);
      void sdk.rpc
        .call<{ text: string }>({ target: 'self', request: { op: 'get' } })
        .then((res) => {
          textEl.textContent = res.text;
        });
      return () => {
        container.innerHTML = '';
      };
    };

    render(
      <L2SandboxHost
        mod={notesMod}
        host={{ moduleRpc }}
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
    expect(iframe.getAttribute('sandbox')).toBe(
      'allow-scripts allow-forms allow-popups allow-popups-to-escape-sandbox',
    );
    expect(iframe.getAttribute('src')).toBe(
      'http://127.0.0.1:17433/mods/ticket-1/esm-notes/index.html?v=abc',
    );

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

    const guestRoot = document.createElement('div');
    document.body.appendChild(guestRoot);
    const cleanup = guestMount(guestRoot, guestSdk);

    await waitFor(() => {
      expect(screen.getByTestId('esm-note-text')).toHaveTextContent('Initial note');
    });

    await user.click(screen.getByTestId('esm-note-save-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('esm-note-text')).toHaveTextContent('Updated note');
    });
    expect(moduleRpc).toHaveBeenCalledWith(
      'local/esm-notes',
      'local/esm-notes',
      { op: 'put', text: 'Updated note' },
      null,
    );

    cleanup();
    guestRoot.remove();
  });

  it('prevents rpc:self privilege escalation across modules in sandbox channel', async () => {
    const selfOnly = new Set(['rpc:self']);
    const caller = { id: 'local/notes' };

    expect(isCapabilityAllowed(selfOnly, 'module:rpc', { target: 'self' }, caller)).toBe(true);
    expect(isCapabilityAllowed(selfOnly, 'module:rpc', {}, caller)).toBe(true);
    expect(isCapabilityAllowed(selfOnly, 'module:rpc', { target: 'local/notes' }, caller)).toBe(
      true,
    );

    // context is already pushed to the guest in the init payload, so
    // context:get needs no context.read declaration.
    expect(isCapabilityAllowed(selfOnly, 'context:get', {}, caller)).toBe(true);
    expect(isCapabilityAllowed(new Set(), 'context:get', {}, caller)).toBe(true);

    expect(isCapabilityAllowed(selfOnly, 'module:rpc', { target: 'local/machines' }, caller)).toBe(
      false,
    );
    expect(isCapabilityAllowed(selfOnly, 'module:rpc', { target: 'other/notes' }, caller)).toBe(
      false,
    );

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

    const onRequest = vi.fn().mockResolvedValue({ ok: true });
    const sdkPromise = createSandboxClientSdk();
    const channel = attachSandboxChannel({
      iframe: fakeIframe,
      id: 'local/notes',
      storageKey: 'local_notes',
      capabilities: ['rpc:self'],
      themeSnapshot: makeTheme('light'),
      context: makeContext(),
      platform: 'macos',
      onRequest,
    });
    const clientSdk = await sdkPromise;

    await clientSdk.rpc.call({ request: { op: 'items' } });
    expect(onRequest).toHaveBeenCalledWith(
      expect.objectContaining({
        kind: 'module:rpc',
        payload: expect.objectContaining({ target: 'local/notes', request: { op: 'items' } }),
      }),
    );

    await expect(
      clientSdk.rpc.call({ target: 'local/machines', request: { op: 'secret' } }),
    ).rejects.toThrow(/capability denied \(rpc:local\/machines\)/);
    expect(onRequest).toHaveBeenCalledTimes(1);
    channel.dispose();
  });

  it('enforces navigation and state write capabilities on L2SandboxHost', async () => {
    const statePatch = vi.fn().mockResolvedValue({ theme: 'dark' });
    const host: L2HostAdapter = { statePatch };
    for (const [caps, expectedDenied] of [
      [['navigation'], 'state:theme'],
      [['state:write'], 'navigation'],
    ] as const) {
      const mod = makeSandboxMod('notes-cap', [...caps]);
      const { unmount } = render(
        <L2SandboxHost
          mod={mod}
          host={host}
          context={makeContext({
            moduleIdentity: { id: 'local/notes-cap', storageKey: 'notes-cap' },
          })}
          themeSnapshot={makeTheme('light')}
          isCompact={false}
        />,
      );
      const iframe = screen.getByTestId('l2-sandbox-iframe-notes-cap') as HTMLIFrameElement;
      const guestPromise = createSandboxClientSdk();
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
      const guestSdk = await guestPromise;
      if (expectedDenied === 'state:theme') {
        await expect(guestSdk.navigation.getState?.()).resolves.toMatchObject({
          activeAppPath: '/',
        });
        await expect(guestSdk.state?.set('theme', 'dark')).rejects.toThrow(
          /capability denied \(state:theme\)/,
        );
      } else {
        await guestSdk.state?.set('theme', 'dark');
        await expect(guestSdk.navigation.getState?.()).rejects.toThrow(
          /capability denied \(navigation\)/,
        );
      }
      unmount();
    }
    expect(statePatch).toHaveBeenCalledWith('local/notes-cap', { theme: 'dark' });
  });

  it('keeps @ride/sdk zero-dependency and free of host-only exports', () => {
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
    ]) {
      expect(forbidden in rideSdk).toBe(false);
    }
  });
});
