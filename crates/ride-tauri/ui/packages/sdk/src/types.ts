export type ResolvedThemeMode = 'light' | 'dark';
export type ThemePreference = 'system' | 'light' | 'dark';
export type GlassTier = 'native-vibrancy' | 'web-blur' | 'mobile-alpha';

export type LocalePreference = 'system' | 'en' | 'zh';

export interface MediaProxyInfo {
  base_url: string;
  token: string;
}

export interface SystemInsets {
  top: number;
  right: number;
  bottom: number;
  left: number;
  ime: number;
}

export interface ModuleStreamEvent<T = unknown> {
  subscription_id: string;
  id: string;
  channel: string;
  payload: T;
}

export interface ExtHttpReply<Res = unknown> {
  status: number;
  headers: Record<string, string>;
  body: Res;
}

export interface RideThemeSnapshot {
  mode: ResolvedThemeMode;
  nativeVibrancy?: boolean;
  /** Host-picked material tier; modules may opt in to styling for it. */
  glassTier?: GlassTier;
}

export interface SandboxLayoutMeta {
  windowChromeTop: number;
  keyboardAnimating: boolean;
}

export interface SubscribeInsetsOptions {
  includeAnimationFrames?: boolean;
}

export interface RideModuleIdentity {
  id: string;
  storageKey?: string;
}

export interface RideModuleContext {
  daemonConnected: boolean;
  moduleIdentity: RideModuleIdentity;
  routePath: string;
  routeParams: Record<string, unknown>;
  theme: ResolvedThemeMode;
  locale: string;
  nativeVibrancy: boolean;
  glassTier?: GlassTier;
}

export interface NavigationRouteItem {
  key: string;
  appPath: string;
  moduleId: string;
  path: string;
  title: string;
  titleI18n?: Record<string, string>;
  placement: 'sidebar' | 'settings_tab';
  icon?: string | null;
  order?: number;
  isDefault?: boolean;
}

export interface NavigationStateSnapshot {
  routes: NavigationRouteItem[];
  activeAppPath: string;
  activeNavKey: string | null;
  daemonLabel: string;
  daemonReady: boolean;
  connectionReady: boolean;
  pendingBundleCount: number;
}

export type SharedStateMap = Record<string, unknown>;

export interface RideSharedStateSdk {
  getSnapshot(): SharedStateMap;
  get<T = unknown>(key: string): T | undefined;
  load(): Promise<SharedStateMap>;
  patch(entries: Record<string, unknown>): Promise<SharedStateMap>;
  set(key: string, value: unknown): Promise<SharedStateMap>;
  subscribe(cb: (state: SharedStateMap, changedKeys: string[]) => void): () => void;
}

export type PlatformName = 'macos' | 'windows' | 'linux' | 'ios' | 'android';

export interface RideModuleSdk {
  ext: {
    http<Res = unknown>(opts: {
      target?: string;
      method: 'GET' | 'POST' | 'PUT' | 'PATCH' | 'DELETE';
      path: string;
      query?: Record<string, string>;
      body?: unknown;
    }): Promise<ExtHttpReply<Res>>;
  };
  rpc: {
    call<Res = unknown>(opts: {
      target?: string;
      channel?: string | null;
      request: unknown;
    }): Promise<Res>;
  };
  stream?: {
    subscribe<T = unknown>(
      opts: {
        target?: string;
        channel: string;
        filter?: unknown;
      },
      cb: (event: ModuleStreamEvent<T>) => void,
    ): () => void;
  };
  media?: {
    streamInfo(): Promise<MediaProxyInfo | null>;
  };
  context: {
    get(): Promise<RideModuleContext>;
    subscribe(cb: (ctx: RideModuleContext) => void): () => void;
  };
  theme: {
    getSnapshot(): RideThemeSnapshot;
    onChange(cb: (snapshot: RideThemeSnapshot) => void): () => void;
  };
  navigation: {
    getSubPath(): string;
    pushSubPath(subPath: string, opts?: { replace?: boolean }): void;
    subscribeSubPath?(cb: (subPath: string) => void): () => void;
    navigateApp(targetRoute: string): Promise<void>;
    navigateModule(
      target: string,
      path?: string,
      params?: Record<string, unknown>,
    ): Promise<void>;
    goBack(): Promise<void>;
    getState?(): Promise<NavigationStateSnapshot>;
    subscribeState?(cb: (state: NavigationStateSnapshot) => void): () => void;
  };
  state?: RideSharedStateSdk;
  layout: {
    /** Remaining system-bar/cutout insets for this module's box (already
     *  reduced by whatever the host chrome consumed), in CSS px. */
    getSafeAreaInsets(): { top: number; right: number; bottom: number; left: number };
    /** Remaining IME (keyboard) height in CSS px. */
    getKeyboardHeight(): number;
    /** Remaining desktop titlebar / traffic-light strip height in CSS px. */
    getWindowChromeTop(): number;
    /** Whether the host is currently forwarding per-frame IME animations. */
    isKeyboardAnimating(): boolean;
    /** Notifies on remaining-inset changes; invokes cb once immediately
     *  with the current value. Set includeAnimationFrames to receive
     *  per-frame keyboard updates. Returns the unsubscribe function. */
    subscribeInsets(
      cb: (insets: SystemInsets, meta: SandboxLayoutMeta) => void,
      opts?: SubscribeInsetsOptions,
    ): () => void;
    getPlatform(): PlatformName;
    getLocale(): string;
  };
}
