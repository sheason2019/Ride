import type { GlassTier, ResolvedThemeMode, ThemePreference } from '@ride/tokens';

export type { GlassTier, ResolvedThemeMode, ThemePreference };

export type ResolvedLocale = 'en' | 'zh';
export type LocalePreference = 'system' | ResolvedLocale;

export function resolveSystemLocale(): ResolvedLocale {
  if (typeof navigator === 'undefined') return 'en';
  const lang = navigator.language.toLowerCase();
  return lang.startsWith('zh') ? 'zh' : 'en';
}

export function resolveLocale(pref: LocalePreference): ResolvedLocale {
  return pref === 'system' ? resolveSystemLocale() : pref;
}

export interface SystemInsets {
  top: number;
  right: number;
  bottom: number;
  left: number;
  ime: number;
}

export interface RideThemeSnapshot {
  mode: ResolvedThemeMode;
  nativeVibrancy?: boolean;
  /** Host-picked material tier; modules may opt in to styling for it. */
  glassTier?: GlassTier;
}

export interface HostLayoutMeta {
  windowChromeTop: number;
  keyboardAnimating: boolean;
}

export interface HostBridgeShellInfo {
  id: string;
  version: string;
}

export interface SubscribeInsetsOptions {
  includeAnimationFrames?: boolean;
}

export interface NavigationEntryItem {
  moduleId: string;
  appPath: string;
  label: string;
  hostRole?: 'peer' | 'central';
}

export interface NavigationStateSnapshot {
  entries: NavigationEntryItem[];
  activeAppPath: string;
  activeModuleId: string | null;
  centralLabel: string;
  centralReady: boolean;
  connectionReady: boolean;
  pendingModuleCount: number;
  modulesSignature?: string;
}

export interface RideShellPreferences {
  theme: ThemePreference;
  locale: LocalePreference;
}

export interface RidePreferencesSdk {
  get(): RideShellPreferences;
  setTheme(theme: ThemePreference): Promise<RideShellPreferences>;
  setLocale(locale: LocalePreference): Promise<RideShellPreferences>;
  subscribe(cb: (preferences: RideShellPreferences) => void): () => void;
}

export type PlatformName = 'macos' | 'windows' | 'linux' | 'ios' | 'android';

export function detectPlatform(): PlatformName {
  if (typeof navigator === 'undefined') return 'macos';
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes('android')) return 'android';
  if (ua.includes('iphone') || ua.includes('ipad') || ua.includes('ipod')) return 'ios';
  if (ua.includes('windows')) return 'windows';
  if (ua.includes('linux')) return 'linux';
  return 'macos';
}

export interface NavigateAppOptions {
  /** Open in a dedicated host window/Activity when supported, or push onto the
   *  shell's native stack while keeping the underlying page alive. */
  push?: boolean;
  /** Optional localized display title for the target window / Android Recents task card. */
  title?: string;
}

export interface RideModuleSdk {
  theme: {
    getSnapshot(): RideThemeSnapshot;
    onChange(cb: (snapshot: RideThemeSnapshot) => void): () => void;
  };
  navigation: {
    navigateApp(targetRoute: string, options?: NavigateAppOptions): Promise<void>;
    goBack(): Promise<void>;
    getState?(): NavigationStateSnapshot | null;
    subscribeState?(cb: (state: NavigationStateSnapshot) => void): () => void;
    registerBackHandler?(handler: () => boolean): () => void;
  };
  preferences?: RidePreferencesSdk;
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
    /** Explicitly pulls the latest safe-area & IME insets from the host over postMessage. */
    requestInsets?(): Promise<SystemInsets>;
    /** Notifies on remaining-inset changes; invokes cb once immediately
     *  with the current value. Set includeAnimationFrames to receive
     *  per-frame keyboard updates. Returns the unsubscribe function. */
    subscribeInsets(
      cb: (insets: SystemInsets, meta: HostLayoutMeta) => void,
      opts?: SubscribeInsetsOptions,
    ): () => void;
    getPlatform(): PlatformName;
    getLocale(): string;
    onLocaleChange?(cb: (locale: string) => void): () => void;
    /** Optional host shell identity & version advertised in `ride:env` (additive). */
    getShellInfo?(): HostBridgeShellInfo | null;
  };
  dispose?(): void;
}
