import { describe, expect, it, vi, afterEach } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import stdEn from '../../../../../../ride-std/ui/src/i18n/en.json';
import stdZh from '../../../../../../ride-std/ui/src/i18n/zh.json';

i18n.addResourceBundle('en', 'translation', stdEn, true, true);
i18n.addResourceBundle('zh', 'translation', stdZh, true, true);
import { ToastProvider } from '@ride/ui';
import {
  mediaAssetUrl,
  modAssetUrl,
  setMediaStreamProxy,
  type HostEventFrame,
  type RideModuleContext,
  type RideModuleSdk,
  type SyncedUiModule,
} from '@ride/sdk';
import { App } from '../App';
import { ImageLightbox } from '../components/ImageLightbox';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import type { HostBridge } from '../state/hostBridge';
import { ChatApp } from '../../../../../../ride-std/ui/src/chat/ChatApp';
import type { ClientSnapshot, PromptView } from '../../../../../../ride-std/ui/src/shared/types';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    prefsLoad: vi.fn().mockResolvedValue({
      theme: 'light',
      locale: 'en',
      daemons: [],
      current: '',
      token: '',
    }),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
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
    bundleInstallUrl: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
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
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { bundle: 'ride-std', module: 'ride-std-chat' },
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
    ext: { http: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: {} }) },
    rpc: { call: vi.fn().mockResolvedValue({}) },
    stream: { subscribe: () => () => {} },
    storage: {
      get: vi.fn().mockResolvedValue(null),
      set: vi.fn().mockResolvedValue(undefined),
      remove: vi.fn().mockResolvedValue(undefined),
      keys: vi.fn().mockResolvedValue([]),
    },
    topics: {
      get: vi.fn().mockResolvedValue(undefined),
      publish: vi.fn().mockResolvedValue(undefined),
      subscribe: () => () => {},
    },
    slots: {
      list: vi.fn().mockResolvedValue([]),
      open: vi.fn().mockResolvedValue(undefined),
      close: vi.fn().mockResolvedValue(undefined),
    },
    context: {
      get: vi.fn().mockResolvedValue(ctx),
      subscribe: () => () => {},
    },
    theme: {
      getSnapshot: () => ({ mode: 'light', tokens: {} }),
      onChange: () => () => {},
    },
    navigation: {
      getSubPath: () => '/',
      pushSubPath: vi.fn(),
      navigateApp: vi.fn().mockResolvedValue(undefined),
      navigateModule: vi.fn().mockResolvedValue(undefined),
      goBack: vi.fn().mockResolvedValue(undefined),
    },
    ui: {
      toast: vi.fn(),
      copyText: vi.fn().mockResolvedValue(undefined),
      openUrl: vi.fn().mockResolvedValue(undefined),
      pickFiles: vi.fn().mockResolvedValue([]),
      previewImage: vi.fn().mockResolvedValue(undefined),
    },
    media: {
      uploadPath: vi.fn().mockResolvedValue('asset:images/path.png'),
      size: vi.fn().mockResolvedValue([640, 480]),
      streamInfo: vi.fn().mockResolvedValue(null),
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getKeyboardHeight: () => 0,
      subscribeInsets: (cb: (i: { top: number; right: number; bottom: number; left: number; ime: number }) => void) => { cb({ top: 0, right: 0, bottom: 0, left: 0, ime: 0 }); return () => {}; },
      getPlatform: () => platform,
      getLocale: () => 'en',
    },
    ...overrides,
  };
}

function makeSandboxMod(module: string, order = 10, isDefault = false): SyncedUiModule {
  return {
    bundle: 'third-party',
    module,
    version: '0.1.0',
    ui: {
      trust: 'sandboxed',
      mode: 'iframe',
      assets: 'ui',
      entry: 'ui/index.html',
      capabilities: ['agent.read'],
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
      dev_url: null,
    },
    ui_sha256: `sha-${module}`,
    cache_dir: null,
  };
}

afterEach(() => {
  setMediaStreamProxy(null);
});

describe('Phase 3 multi-platform polish, shortcuts, lightbox, mobile insets & media proxy', () => {
  it('routes Linux mediaAssetUrl through loopback Range proxy with token while keeping custom schemes on other platforms', () => {
    setMediaStreamProxy({
      base_url: 'http://127.0.0.1:41234',
      token: 'secret-token-xyz',
    });

    expect(mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'linux')).toBe(
      'http://127.0.0.1:41234/agent-1/images/demo.mp4?token=secret-token-xyz',
    );
    expect(mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'macos')).toBe(
      'ride-media://agent-1/images/demo.mp4',
    );
    expect(mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'ios')).toBe(
      'ride-media://agent-1/images/demo.mp4',
    );
    expect(mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'windows')).toBe(
      'https://ride-media.localhost/agent-1/images/demo.mp4',
    );
    expect(mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android')).toBe(
      'https://ride-media.localhost/agent-1/images/demo.mp4',
    );
  });

  it('follows the tauri.localhost page protocol for custom-scheme URLs (http dev vs https release)', () => {
    // Android dev: hub is http://tauri.localhost, Wry only intercepts http.
    expect(
      mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android', null, 'http://tauri.localhost'),
    ).toBe('http://ride-media.localhost/agent-1/images/demo.mp4');
    expect(
      modAssetUrl('ride-std', 'ride-std-chat', 'index.html', 'android', 'v1', 'http://tauri.localhost'),
    ).toBe('http://ride-mod.localhost/ride-std/ride-std-chat/index.html?v=v1');
    // Android release / Windows: hub is https://tauri.localhost.
    expect(
      mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'android', null, 'https://tauri.localhost'),
    ).toBe('https://ride-media.localhost/agent-1/images/demo.mp4');
    expect(
      mediaAssetUrl('agent-1', 'asset:images/demo.mp4', 'windows', null, 'https://tauri.localhost'),
    ).toBe('https://ride-media.localhost/agent-1/images/demo.mp4');
    expect(
      modAssetUrl(
        'ride-std',
        'ride-std-workspace-ui',
        'index.html',
        'windows',
        null,
        'https://tauri.localhost',
      ),
    ).toBe('https://ride-mod.localhost/ride-std/ride-std-workspace-ui/index.html');
    expect(
      modAssetUrl(
        'ride-std',
        'ride-std-workspace-ui',
        'index.html',
        'android',
        null,
        'https://tauri.localhost',
      ),
    ).toBe('https://ride-mod.localhost/ride-std/ride-std-workspace-ui/index.html');
    // Direct-scheme platforms stay direct regardless of page origin, and a
    // non-http tauri.localhost lookalike origin never downgrades to http.
    expect(
      modAssetUrl('ride-std', 'ride-std-chat', 'index.html', 'macos', null, 'http://tauri.localhost'),
    ).toBe('ride-mod://ride-std/ride-std-chat/index.html');
    expect(
      modAssetUrl(
        'ride-std',
        'ride-std-chat',
        'index.html',
        'android',
        null,
        'http://tauri.localhost.evil.example',
      ),
    ).toBe('https://ride-mod.localhost/ride-std/ride-std-chat/index.html');
  });

  it('retains up to three mobile guests and evicts only the least-recently-used beyond that', async () => {
    const sdk = makeSdk('android');
    const ctx = makeContext();
    const renderMod = (mod: ReturnType<typeof makeSandboxMod>) => (
      <L2SandboxHost
        mod={mod}
        sdk={sdk}
        context={ctx}
        themeSnapshot={{ mode: 'light', tokens: {} }}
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
  });

  it('supports ImageLightbox zoom controls, keyboard +/-/0 shortcuts, and Esc dismissal', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const onClose = vi.fn();

    render(
      <ImageLightbox
        image={{ src: 'ride-media://agent-1/shot.png', alt: 'Screenshot' }}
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
      sender: null,
    };

    const snapshot: ClientSnapshot = {
      agents: [
        {
          id: 'agent-1',
          name: 'Iris',
          model: 'claude-4',
          effort: 'medium',
          parent_id: null,
          state: 'Answering',
          busy: true,
          failed: null,
          interrupted: false,
          state_label: 'working',
          status_label: 'Working',
          usage_parts: [],
          time_label: 'now',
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
    const previewImage = vi.fn().mockResolvedValue(undefined);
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
      ui: {
        toast: vi.fn(),
        copyText: vi.fn().mockResolvedValue(undefined),
        openUrl: vi.fn().mockResolvedValue(undefined),
        pickFiles: vi.fn().mockResolvedValue([]),
        previewImage,
      },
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
    expect(previewImage).toHaveBeenCalledWith('ride-media://agent-1/images/drop.png', 'dropped.png');

    fireEvent.keyDown(window, { key: 'f', metaKey: true });
    fireEvent.keyDown(window, { key: 'f', ctrlKey: true });
    expect(screen.queryByTestId('chat-find-bar')).not.toBeInTheDocument();
    expect(screen.queryByTestId('chat-find-btn')).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(interruptCalls).toEqual(['agent-1']);
  });

  it('opens CommandPalette via Cmd/Ctrl+K, drives mobile CSS insets via visualViewport/ride:insets, and unwinds Android predictive back stack', async () => {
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

    // Cmd/Ctrl+K opens CommandPalette, filters dynamic module route, and executes navigation
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect(screen.getByTestId('command-palette')).toBeInTheDocument();

    const paletteInput = screen.getByTestId('command-palette-input');
    await user.type(paletteInput, 'workspace-mod');
    await user.click(screen.getByTestId('command-item-mod:third-party/workspace-mod:/workspace-mod'));
    await waitFor(() => {
      expect(screen.queryByTestId('command-palette')).not.toBeInTheDocument();
      expect(screen.getByTestId('l2-sandbox-iframe-workspace-mod')).toBeInTheDocument();
    });

    // Android predictive back callback unwinds palette -> non-default route -> default
    // route -> daemon page -> returns false at the daemon list root
    const win = window as unknown as { __rideHandleBack?: () => boolean };
    expect(typeof win.__rideHandleBack).toBe('function');

    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    act(() => {
      expect(win.__rideHandleBack!()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.queryByTestId('command-palette')).not.toBeInTheDocument();
    });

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
