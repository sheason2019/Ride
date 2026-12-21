import { describe, expect, it, vi, afterEach } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
import { ImageLightbox, ToastProvider } from '@ride/ui';
import {
  clearMediaUrlCache,
  createSandboxClientSdk,
  fallbackMediaAssetUrl,
  resolveMediaAssetUrl,
  setMediaUrlResolver,
  type RideModuleContext,
  type RideModuleSdk,
} from '@ride/sdk';
import {
  modAssetUrl,
  type HostEventFrame,
  type SyncedUiModule,
} from '../state/hostApi';
import { App } from '../App';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import type { HostBridge } from '../state/hostBridge';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import type { ClientSnapshot, PromptView } from '../../../../../../ride-std/ui/src/shared/types';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    stateLoad: vi.fn().mockResolvedValue({ theme: 'light', locale: 'en' }),
    statePatch: vi.fn().mockImplementation(async (entries) => ({ theme: 'light', locale: 'en', ...entries })),
    daemonsLoad: vi.fn().mockResolvedValue({ daemons: [], current: '', token: '' }),
    bootStatus: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 2, ui_module_count: 2 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      connection_ready: true,
      ui_module_count: 2,
      url: 'http://127.0.0.1:17433',
      bundle_sync: { phase: 'ready', module_count: 2, ui_module_count: 2 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({ id: 'local/x', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ id: 'local/x', version: '0.1.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ id: 'local/x', version: '0.1.0', enabled: true, pending: [] }),
    bundlesList: vi.fn().mockResolvedValue([]),
    uiModulesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue({ phase: 'ready', module_count: 2, ui_module_count: 2 }),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleArchive: vi.fn().mockResolvedValue(null),
    ...overrides,
  };
}

function makeContext(overrides: Partial<RideModuleContext> = {}): RideModuleContext {
  return {
    daemonConnected: true,
    moduleIdentity: { id: 'ghcr.io/sheason2019/ride-std-chat' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
    ...overrides,
  };
}

function makeSdk(
  platform: 'macos' | 'windows' | 'linux' | 'ios' | 'android',
  overrides: Partial<RideModuleSdk> = {},
): RideModuleSdk {
  const ctx = makeContext();
  return {
    rpc: { call: vi.fn().mockResolvedValue({}) },
    stream: { subscribe: () => () => {} },
    context: {
      get: vi.fn().mockResolvedValue(ctx),
      subscribe: () => () => {},
    },
    theme: {
      getSnapshot: () => ({ mode: 'light' }),
      onChange: () => () => {},
    },
    navigation: {
      getSubPath: () => '/',
      pushSubPath: vi.fn(),
      navigateApp: vi.fn().mockResolvedValue(undefined),
      navigateModule: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
    },
    media: {
      resolveUrl: vi.fn(async (scope: string, p: string) => `asset://${encodeURIComponent(scope)}/${p}`),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      getWindowChromeTop: () => 0,
      isKeyboardAnimating: () => false,
      subscribeInsets: (cb) => {
        cb({ top: 0, right: 0, bottom: 0, left: 0, ime: 0 }, { windowChromeTop: 0, keyboardAnimating: false });
        return () => {};
      },
      getPlatform: () => platform,
      getLocale: () => 'en',
    },
    ...overrides,
  };
}

function makeSandboxMod(module: string, order = 10, isDefault = false): SyncedUiModule {
  return {
    id: `local/${module}`,
    storage_key: module,
    version: '0.1.0',
    ui: {
      assets: 'ui',
      entry: 'ui/index.html',
      capabilities: ['agent.read', 'navigation'],
      routes: [
        {
          path: `/${module}`,
          title: module,
          placement: 'sidebar',
          icon: null,
          order,
          is_default: isDefault,
        },
      ],
    },
    ui_sha256: `sha-${module}`,
    cache_dir: null,
  };
}

afterEach(() => {
  setMediaUrlResolver(null);
  clearMediaUrlCache();
});

describe('Phase 3 multi-platform polish, shortcuts, lightbox, mobile insets & protocol-asset', () => {
  it('formats fallback asset URLs for native protocol-asset across platforms', () => {
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'linux')).toBe(
      'asset://agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'macos')).toBe(
      'asset://agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'ios')).toBe(
      'asset://agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'windows')).toBe(
      'https://asset.localhost/agent-1/images/demo.mp4',
    );
    expect(fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android')).toBe(
      'https://asset.localhost/agent-1/images/demo.mp4',
    );
  });

  it('caches and deduplicates in-flight resolveMediaAssetUrl calls', async () => {
    const resolver = vi.fn(async (scope: string, rel: string) => `asset://resolved/${scope}/${rel}`);
    setMediaUrlResolver(resolver);

    const [a, b] = await Promise.all([
      resolveMediaAssetUrl('agent-1', 'asset:images/demo.png'),
      resolveMediaAssetUrl('agent-1', 'images/demo.png'),
    ]);
    expect(a).toBe('asset://resolved/agent-1/images/demo.png');
    expect(b).toBe('asset://resolved/agent-1/images/demo.png');
    expect(resolver).toHaveBeenCalledTimes(1);

    const c = await resolveMediaAssetUrl('agent-1', 'asset:images/demo.png');
    expect(c).toBe('asset://resolved/agent-1/images/demo.png');
    expect(resolver).toHaveBeenCalledTimes(1);
  });

  it('follows the tauri.localhost page protocol for custom-scheme URLs (http dev vs https release)', () => {
    // Android dev: hub is http://tauri.localhost, Wry only intercepts http.
    expect(
      fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android', 'http://tauri.localhost'),
    ).toBe('http://asset.localhost/agent-1/images/demo.mp4');
    expect(
      modAssetUrl('ride-std-chat_key', 'index.html', 'android', 'v1', 'http://tauri.localhost'),
    ).toBe('http://ride-mod.localhost/ride-std-chat_key/index.html?v=v1');
    // Android release / Windows: hub is https://tauri.localhost.
    expect(
      fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android', 'https://tauri.localhost'),
    ).toBe('https://asset.localhost/agent-1/images/demo.mp4');
    expect(
      fallbackMediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'windows', 'https://tauri.localhost'),
    ).toBe('https://asset.localhost/agent-1/images/demo.mp4');
    expect(
      modAssetUrl(
        'ride-std-workspace_key',
        'index.html',
        'windows',
        null,
        'https://tauri.localhost',
      ),
    ).toBe('https://ride-mod.localhost/ride-std-workspace_key/index.html');
    expect(
      modAssetUrl(
        'ride-std-workspace_key',
        'index.html',
        'android',
        null,
        'https://tauri.localhost',
      ),
    ).toBe('https://ride-mod.localhost/ride-std-workspace_key/index.html');
    // Direct-scheme platforms stay direct regardless of page origin, and a
    // non-http tauri.localhost lookalike origin never downgrades to http.
    expect(
      modAssetUrl('ride-std-chat_key', 'index.html', 'macos', null, 'http://tauri.localhost'),
    ).toBe('ride-mod://ride-std-chat_key/index.html');
    expect(
      modAssetUrl(
        'ride-std-chat_key',
        'index.html',
        'android',
        null,
        'http://tauri.localhost.evil.example',
      ),
    ).toBe('https://ride-mod.localhost/ride-std-chat_key/index.html');
  });

  it('retains up to three mobile guests and evicts only the least-recently-used beyond that', async () => {
    const uaSpy = vi.spyOn(window.navigator, 'userAgent', 'get').mockReturnValue('Android');
    try {
      const ctx = makeContext();
      const renderMod = (mod: ReturnType<typeof makeSandboxMod>) => (
        <L2SandboxHost
          mod={mod}
          context={ctx}
          themeSnapshot={{ mode: 'light' }}
          isCompact={false}
        />
      );

      const { rerender } = render(renderMod(makeSandboxMod('mod-a')));
      expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBeInTheDocument();

      rerender(renderMod(makeSandboxMod('mod-b')));
      rerender(renderMod(makeSandboxMod('mod-c')));
      // All three Tier-2 guests stay warm across page switches.
      expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-mod-c')).toBeInTheDocument();

      rerender(renderMod(makeSandboxMod('mod-d')));
      await waitFor(() => {
        expect(screen.queryByTestId('l2-sandbox-iframe-mod-a')).not.toBeInTheDocument();
      });
      expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-mod-c')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-mod-d')).toBeInTheDocument();
    } finally {
      uaSpy.mockRestore();
    }
  });

  it('supports ImageLightbox zoom controls, keyboard +/-/0 shortcuts, and Esc dismissal', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const onClose = vi.fn();

    render(
      <ImageLightbox
        image={{ src: 'asset://agent-1/shot.png', alt: 'Screenshot' }}
        onClose={onClose}
      />,
    );

    expect(screen.getByTestId('image-lightbox')).toBeInTheDocument();
    expect(screen.getByText('100%')).toBeInTheDocument();

    await user.click(screen.getByTestId('lightbox-zoom-in'));
    expect(screen.getByText('125%')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: '+' });
    expect(screen.getByText('150%')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: '0' });
    expect(screen.getByText('100%')).toBeInTheDocument();

    await user.click(screen.getByTestId('lightbox-zoom-out'));
    expect(screen.getByText('75%')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it('handles drag-and-drop attachment upload, Cmd/Ctrl+F find, and layered Esc close/interrupt in L2 ChatApp', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    if (!URL.createObjectURL) {
      URL.createObjectURL = vi.fn(() => 'blob:drop-preview');
    }

    const row: PromptView = {
      id: 'r-0',
      role: 'Assistant',
      status: 'Complete',
      parts: [{ Content: { text: 'Hello needle world', image_sizes: [] } }],
      images: [],
      badges: [],
    };

    const snapshot: ClientSnapshot = {
      agents: [
        {
          id: 'agent-1',
          name: 'Iris',
          model: 'claude-4',
          effort: 'medium',
          state: 'Answering',
          busy: true,
          failed: null,
          interrupted: false,
          state_label: 'working',
          status_label: 'Working',
          usage_parts: [],
          badges: [],
          context_label: null,
        },
      ],
      models: [
        {
          id: 'claude-4',
          name: 'claude-4',
          provider: 'anthropic',
          default: true,
          input: ['text', 'image'],
          effort: ['low', 'medium', 'high'],
        },
      ],
      commands: [],
      selected: 'agent-1',
      live_state: {
        busy: true,
        state_label: 'working',
        started: true,
        row_count: 1,
        inbox: [],
      },
    };

    const interruptCalls: string[] = [];
    const rpcCall = vi.fn().mockImplementation(async ({ request }: { request: Record<string, unknown> }) => {
      if (request.op === 'snapshot') return snapshot;
      if (request.op === 'prompt_at') return row;
      if (request.op === 'upload_media_bytes') return { handle: 'asset:images/drop.png' };
      if (request.op === 'interrupt') {
        interruptCalls.push(String(request.agent_id));
        return null;
      }
      return null;
    });

    const sdk = makeSdk('macos', {
      rpc: { call: rpcCall },
    });

    render(
      <ToastProvider>
        <div style={{ height: '500px', display: 'flex' }}>
          <ChatApp sdk={sdk} />
        </div>
      </ToastProvider>,
    );

    const chatScreen = await screen.findByTestId('chat-screen');
    await waitFor(() => {
      expect(rpcCall).toHaveBeenCalledWith(
        expect.objectContaining({
          request: { op: 'prompt_at', agent_id: 'agent-1', index: 0 },
        }),
      );
    });

    const dropFile = new File([new Uint8Array([1, 2, 3])], 'dropped.png', { type: 'image/png' });
    if (typeof dropFile.arrayBuffer !== 'function') {
      Object.defineProperty(dropFile, 'arrayBuffer', {
        value: async () => new Uint8Array([1, 2, 3]).buffer,
      });
    }
    fireEvent.dragOver(chatScreen, { dataTransfer: { types: ['Files'] } });
    expect(screen.getByTestId('chat-drop-overlay')).toBeInTheDocument();
    fireEvent.drop(chatScreen, { dataTransfer: { files: [dropFile] } });

    await waitFor(() => {
      expect(screen.getByAltText('dropped.png')).toBeInTheDocument();
    });

    await user.click(screen.getByAltText('dropped.png'));
    expect(await screen.findByTestId('image-lightbox')).toBeInTheDocument();
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByTestId('image-lightbox')).not.toBeInTheDocument();
    });

    fireEvent.keyDown(window, { key: 'f', metaKey: true });
    fireEvent.keyDown(window, { key: 'f', ctrlKey: true });
    expect(screen.queryByTestId('chat-find-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chat-find-btn')).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(interruptCalls).toEqual(['agent-1']);
  });

  it('drives mobile CSS insets via visualViewport/ride:insets and unwinds Android predictive back stack', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const uiModules = [makeSandboxMod('chat-mod', 10, true), makeSandboxMod('workspace-mod', 20, false)];
    const bridge = makeBridge({
      uiModulesList: vi.fn().mockResolvedValue(uiModules),
      subscribeHostEvents: vi.fn().mockImplementation(async (_cb: (frame: HostEventFrame) => void) => {}),
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('daemon-list-view')).toBeInTheDocument();
    });
    await user.click(screen.getByTestId('daemon-item-__local__'));
    await waitFor(() => {
      expect(screen.getByTestId('daemon-enter-workspace-btn')).toBeEnabled();
    });
    await user.click(screen.getByTestId('daemon-enter-workspace-btn'));

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-chat-mod')).toBeInTheDocument();
    });

    // Native ride:insets event syncs --safe-area-* and --keyboard-height CSS tokens
    act(() => {
      window.dispatchEvent(
        new CustomEvent('ride:insets', {
          detail: { top: 44, right: 0, bottom: 34, left: 0, ime: 312 },
        }),
      );
    });
    expect(document.documentElement.style.getPropertyValue('--safe-area-top')).toBe('44px');
    expect(document.documentElement.style.getPropertyValue('--safe-area-bottom')).toBe('34px');
    expect(document.documentElement.style.getPropertyValue('--keyboard-height')).toBe('312px');

    // Cmd/Ctrl+K no longer opens CommandPalette
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect(screen.queryByTestId('command-palette')).not.toBeInTheDocument();

    // Navigate from chat-mod to workspace-mod via guest SDK navigation
    const chatFrame = screen.getByTestId('l2-sandbox-iframe-chat-mod') as HTMLIFrameElement;
    const chatSdkPromise = createSandboxClientSdk();
    Object.defineProperty(chatFrame, 'contentWindow', {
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
    fireEvent.load(chatFrame);
    const chatSdk = await chatSdkPromise;
    await act(async () => {
      await chatSdk.navigation.navigateApp('/m/local%2Fworkspace-mod/workspace-mod');
    });
    await waitFor(() => {
      expect(screen.getByTestId('l2-sandbox-iframe-workspace-mod')).toBeInTheDocument();
    });

    // Android predictive back callback unwinds non-default route -> default
    // route -> daemon page -> returns false at the daemon list root
    const win = window as unknown as { __rideHandleBack?: () => boolean };
    expect(typeof win.__rideHandleBack).toBe('function');

    act(() => {
      expect(win.__rideHandleBack!()).toBe(true);
    });
    await waitFor(() => {
      const chatFrame = screen.getByTestId('l2-sandbox-iframe-chat-mod') as HTMLIFrameElement;
      expect(
        chatFrame.closest('[data-testid^="l2-sandbox-slot-"]')?.getAttribute('data-view-active'),
      ).toBe('true');
    });

    act(() => {
      expect(win.__rideHandleBack!()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('daemon-screen').closest('[aria-hidden="true"]')).toBeNull();
    });

    expect(win.__rideHandleBack!()).toBe(false);
  });
});
