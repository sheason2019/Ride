/// <reference path="./env.d.ts" />
import tokensCss from './tokens.css?raw';

export const SEED_COLOR = '#2563EB' as const;

export type ResolvedThemeMode = 'light' | 'dark';
export type ThemePreference = 'system' | 'light' | 'dark';

/**
 * Material tier the host picked for this surface:
 * - native-vibrancy: OS window vibrancy shows through, low-alpha panes.
 * - web-blur: no OS vibrancy, mid-alpha panes + backdrop-filter blur.
 * - mobile-alpha: mobile WebView, backdrop-filter disabled via variables.
 */
export type GlassTier = 'native-vibrancy' | 'web-blur' | 'mobile-alpha';

export interface ThemeTokenSnapshotOptions {
  nativeVibrancy?: boolean;
  glassTier?: GlassTier;
}

export function resolveGlassTier(opts?: ThemeTokenSnapshotOptions): GlassTier {
  if (opts?.glassTier) return opts.glassTier;
  return opts?.nativeVibrancy ? 'native-vibrancy' : 'web-blur';
}

function parseCssVarBlock(css: string, selectorRe: RegExp): Record<string, string> {
  const match = selectorRe.exec(css);
  if (!match?.[1]) return {};
  const vars: Record<string, string> = {};
  for (const line of match[1].split('\n')) {
    const trimmed = line.trim();
    if (!trimmed.startsWith('--')) continue;
    const colonIdx = trimmed.indexOf(':');
    if (colonIdx === -1) continue;
    const key = trimmed.slice(0, colonIdx).trim();
    const val = trimmed.slice(colonIdx + 1).replace(/;\s*$/, '').trim();
    vars[key] = val;
  }
  return vars;
}

const rootVars = parseCssVarBlock(tokensCss, /:root\s*\{([^}]*)\}/);
export const DARK_TOKENS: Record<string, string> = parseCssVarBlock(
  tokensCss,
  /:root\.dark,\s*:root\[data-theme="dark"\]\s*\{([^}]*)\}/,
);
// Vibrancy and mobile-alpha blocks are generated into tokens.css next to the
// light/dark blocks (scripts/generate-tokens.ts is their only source), so
// the snapshot can ship the same values the Tier-1 stylesheet applies.
const vibrancyLightVars = parseCssVarBlock(
  tokensCss,
  /:root\[data-native-vibrancy="true"\]\s*\{(?:\r?\n)([^}]*)\}/,
);
const vibrancyDarkVars = parseCssVarBlock(
  tokensCss,
  /:root\[data-native-vibrancy="true"\]\.dark,\s*:root\[data-native-vibrancy="true"\]\[data-theme="dark"\]\s*\{([^}]*)\}/,
);
const mobileAlphaVars = parseCssVarBlock(
  tokensCss,
  /:root\[data-glass-tier="mobile-alpha"\]\s*\{([^}]*)\}/,
);

export const LIGHT_TOKENS: Record<string, string> = {};
export const STATIC_TOKENS: Record<string, string> = {};

for (const [key, val] of Object.entries(rootVars)) {
  if (key in DARK_TOKENS) {
    LIGHT_TOKENS[key] = val;
  } else {
    // Inset layers keep their raw expressions here; the sandbox SDK writes
    // the pushed remaining values over the snapshot on the guest :root, so
    // an L2 reads 0 until the first ride:insets push and true remaining
    // values afterwards.
    STATIC_TOKENS[key] = val;
  }
}

export function getThemeTokenSnapshot(
  mode: ResolvedThemeMode,
  opts?: ThemeTokenSnapshotOptions,
): Record<string, string> {
  const tier = resolveGlassTier(opts);
  const tierVars =
    tier === 'native-vibrancy'
      ? mode === 'dark'
        ? vibrancyDarkVars
        : vibrancyLightVars
      : tier === 'mobile-alpha'
        ? mobileAlphaVars
        : {};
  return {
    ...STATIC_TOKENS,
    ...(mode === 'dark' ? DARK_TOKENS : LIGHT_TOKENS),
    ...tierVars,
  };
}
