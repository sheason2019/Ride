import { describe, expect, it, vi, afterEach } from 'vitest';
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import '../i18n';
import i18n from '../i18n';
import { ToastProvider } from '@ride/ui';
import {
  getMediaStreamProxy,
  mediaAssetUrl,
  setMediaStreamProxy,
  type RideModuleContext,
  type RideModuleSdk,
  type SyncedUiModule,
} from '@ride/sdk';
import type { AgentView, LiveState, ModelView, PromptView } from '../state/legacyTypes';
import { App } from '../App';
import { ImageLightbox } from '../components/ImageLightbox';
import { L2SandboxHost } from '../microfrontends/L2SandboxHost';
import { ChatScreen } from '../modules/chat/ChatScreen';
import type { HostBridge } from '../state/hostBridge';

function makeBridge(overrides: Partial<HostBridge> = {}): HostBridge {
  return {
    prefsLoad: vi.fn().mockResolvedValue({
      sidebar: 'shown',
      sidebar_mode: '',
      theme: 'light',
      locale: 'en',
      daemons: [],
      current: '',
      token: '',
    }),
    prefsSave: vi.fn().mockResolvedValue(undefined),
    bootStart: vi.fn().mockResolvedValue({
      ready: true,
      engine_ready: true,
      url: 'http://127.0.0.1:17433',
      selected: null,
      bundle_sync: { phase: 'ready', has_engine: true, module_count: 1 },
    }),
    daemonSwitch: vi.fn().mockResolvedValue({
      ready: true,
      engine_ready: true,
      url: 'http://127.0.0.1:17433',
      selected: null,
      bundle_sync: { phase: 'ready', has_engine: true, module_count: 1 },
    }),
    daemonForget: vi.fn().mockResolvedValue([]),
    bundleInstallUrl: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleInstallBytes: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundleSetEnabled: vi.fn().mockResolvedValue({ name: 'x', version: '0.1.0', enabled: true, pending: [] }),
    bundlesList: vi.fn().mockResolvedValue([]),
    syncBundles: vi.fn().mockResolvedValue(true),
    subscribeHostEvents: vi.fn().mockResolvedValue(undefined),
    pickBundleZip: vi.fn().mockResolvedValue(null),
    sendChat: vi.fn().mockResolvedValue(undefined),
    interrupt: vi.fn().mockResolvedValue(undefined),
    withdraw: vi.fn().mockResolvedValue(undefined),
    runSlash: vi.fn().mockResolvedValue(undefined),
    uploadMediaBytes: vi.fn().mockResolvedValue('asset:images/drop.png'),
    extHttp: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } }),
    meta: vi.fn().mockResolvedValue({
      efforts: ['low', 'medium', 'high'],
      api_types: ['openai-responses'],
      default_api_type: 'openai-responses',
    }),
    getConfig: vi.fn().mockResolvedValue({ providers: {}, models: {}, defaults: {} }),
    saveConfig: vi.fn().mockResolvedValue([]),
    ...overrides,
  };
}

const sampleAgents: AgentView[] = [
  {
    id: 'agent-1',
    name: 'Iris',
    model: 'claude-4',
    effort: 'medium',
    parent_id: null,
    state: 'Idle',
    busy: false,
    failed: null,
    interrupted: false,
    state_label: 'idle',
    status_label: 'Idle',
    usage_parts: [],
    time_label: 'now',
    context_label: null,
  },
  {
    id: 'agent-2',
    name: 'Reviewer',
    model: 'claude-4',
    effort: null,
    parent_id: null,
    state: 'Idle',
    busy: false,
    failed: null,
    interrupted: false,
    state_label: 'idle',
    status_label: 'Idle',
    usage_parts: [],
    time_label: 'now',
    context_label: null,
  },
];

const sampleModels: ModelView[] = [
  {
    id: 'claude-4',
    name: 'claude-4',
    provider: 'anthropic',
    default: true,
    input: ['text', 'image'],
    effort: ['low', 'medium', 'high'],
  },
];

function makeContext(overrides: Partial<RideModuleContext> = {}): RideModuleContext {
  return {
    daemonUrl: 'http://127.0.0.1:17433',
    daemonConnected: true,
    moduleIdentity: { bundle: 'third-party', module: 'mod-a' },
    routePath: '/',
    routeParams: {},
    theme: 'light',
    locale: 'en',
    nativeVibrancy: false,
    ...overrides,
  };
}

function makeSdk(platform: 'macos' | 'windows' | 'linux' | 'ios' | 'android'): RideModuleSdk {
  const ctx = makeContext();
  return {
    ext: { http: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: {} }) },
    rpc: { call: vi.fn().mockResolvedValue({}) },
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
    },
    layout: {
      getSafeAreaInsets: () => ({ top: 0, right: 0, bottom: 0, left: 0 }),
      getPlatform: () => platform,
      getLocale: () => 'en',
    },
  };
}

function makeSandboxMod(module: string): SyncedUiModule {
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
      routes: [{ path: `/${module}`, title: module, placement: 'sidebar', icon: null }],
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
    expect(getMediaStreamProxy()?.base_url).toBe('http://127.0.0.1:41234');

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

  it('enforces strict LRU=1 eviction for mobile (iOS/Android) L2SandboxHost iframes', async () => {
    const sdk = makeSdk('android');
    const ctx = makeContext();
    const modA = makeSandboxMod('mod-a');
    const modB = makeSandboxMod('mod-b');

    const { rerender } = render(
      <L2SandboxHost
        mod={modA}
        sdk={sdk}
        context={ctx}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    expect(screen.getByTestId('l2-sandbox-iframe-mod-a')).toBeInTheDocument();

    rerender(
      <L2SandboxHost
        mod={modB}
        sdk={sdk}
        context={ctx}
        themeSnapshot={{ mode: 'light', tokens: {} }}
        isCompact={false}
      />,
    );
    await waitFor(() => {
      expect(screen.queryByTestId('l2-sandbox-iframe-mod-a')).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('l2-sandbox-iframe-mod-b')).toBeInTheDocument();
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

  it('handles drag-and-drop attachment upload, Cmd/Ctrl+F find, and layered Esc close/interrupt in ChatScreen', async () => {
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
    const bridge = makeBridge({
      rowCount: vi.fn().mockResolvedValue(1),
      promptAt: vi.fn().mockResolvedValue(row),
    });
    const live: LiveState = {
      busy: true,
      state_label: 'working',
      started: true,
      row_count: 1,
      inbox: [],
    };
    const onPreviewImage = vi.fn();

    render(
      <ToastProvider>
        <div style={{ height: '500px', display: 'flex' }}>
          <ChatScreen
            bridge={bridge}
            agents={sampleAgents}
            models={sampleModels}
            commands={[]}
            selectedAgentId="agent-1"
            liveState={live}
            conversationTick={{ seq: 1, step: { kind: 'whole' } }}
            uiModules={[]}
            themeSnapshot={{ mode: 'light', tokens: {} }}
            isCompact={false}
            onSelectAgent={vi.fn().mockResolvedValue(undefined)}
            onOpenSettings={vi.fn()}
            onPreviewImage={onPreviewImage}
            createSdkForModule={() => makeSdk('macos')}
            moduleContext={makeContext({ routeParams: { agentId: 'agent-1' } })}
          />
        </div>
      </ToastProvider>,
    );

    // Drag-and-drop file onto chat screen shows overlay then uploads
    const chatScreen = screen.getByTestId('chat-screen');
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
      expect(bridge.uploadMediaBytes).toHaveBeenCalledWith('agent-1', expect.any(Uint8Array));
      expect(screen.getByAltText('dropped.png')).toBeInTheDocument();
    });

    // Clicking attachment thumbnail triggers lightbox preview callback
    await user.click(screen.getByAltText('dropped.png'));
    expect(onPreviewImage).toHaveBeenCalledWith(
      'ride-media://agent-1/images/drop.png',
      'dropped.png',
    );

    // Cmd/Ctrl+F opens find bar; first Esc closes find bar without interrupting; second Esc interrupts busy agent
    fireEvent.keyDown(window, { key: 'f', metaKey: true });
    expect(screen.getByTestId('chat-find-bar')).toBeInTheDocument();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(screen.queryByTestId('chat-find-bar')).not.toBeInTheDocument();
    expect(bridge.interrupt).not.toHaveBeenCalled();

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(bridge.interrupt).toHaveBeenCalledTimes(1);
  });

  it('opens CommandPalette via Cmd/Ctrl+K, drives mobile CSS insets via visualViewport/ride:insets, and unwinds Android predictive back stack', async () => {
    await i18n.changeLanguage('en');
    const user = userEvent.setup();
    const bridge = makeBridge({
      rowCount: vi.fn().mockResolvedValue(0),
      extHttp: vi.fn().mockResolvedValue({ status: 200, headers: {}, body: { machines: [] } }),
    });
    let eventCb: ((frame: { type: string; data: unknown }) => void) | null = null;
    bridge.subscribeHostEvents = vi.fn().mockImplementation(async (cb) => {
      eventCb = cb;
    });

    render(<App bridge={bridge} />);

    await waitFor(() => {
      expect(screen.getByTestId('host-ready-screen')).toBeInTheDocument();
    });

    act(() => {
      eventCb?.({
        type: 'agents',
        data: sampleAgents,
      });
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

    // Cmd/Ctrl+K opens CommandPalette, filters items, and executes navigation
    fireEvent.keyDown(window, { key: 'k', ctrlKey: true });
    expect(screen.getByTestId('command-palette')).toBeInTheDocument();

    const paletteInput = screen.getByTestId('command-palette-input');
    await user.type(paletteInput, 'Workspace');
    await user.click(screen.getByTestId('command-item-nav:workspace'));
    await waitFor(() => {
      expect(screen.queryByTestId('command-palette')).not.toBeInTheDocument();
      expect(screen.getByTestId('workspace-screen')).toBeInTheDocument();
    });

    // Android predictive back callback unwinds non-chat route -> chat -> returns false at root
    const win = window as unknown as { __RIDE_HANDLE_BACK__?: () => boolean };
    expect(typeof win.__RIDE_HANDLE_BACK__).toBe('function');

    fireEvent.keyDown(window, { key: 'k', metaKey: true });
    expect(screen.getByTestId('command-palette')).toBeInTheDocument();
    act(() => {
      expect(win.__RIDE_HANDLE_BACK__!()).toBe(true);
    });
    expect(screen.queryByTestId('command-palette')).not.toBeInTheDocument();

    act(() => {
      expect(win.__RIDE_HANDLE_BACK__!()).toBe(true);
    });
    await waitFor(() => {
      expect(screen.getByTestId('chat-screen')).toBeInTheDocument();
    });

    expect(win.__RIDE_HANDLE_BACK__!()).toBe(false);
  });
});
