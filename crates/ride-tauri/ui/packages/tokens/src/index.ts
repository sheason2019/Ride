export { SEED_COLOR } from './seed';

export type ResolvedThemeMode = 'light' | 'dark';
export type ThemePreference = 'system' | 'light' | 'dark';

/**
 * Material tier the host picked for this surface:
 * - native-vibrancy: OS window vibrancy shows through, low-alpha panes.
 * - web-blur: no OS vibrancy, mid-alpha panes + backdrop-filter blur.
 * - mobile-alpha: mobile WebView, backdrop-filter disabled via variables.
 */
export type GlassTier = 'native-vibrancy' | 'web-blur' | 'mobile-alpha';
