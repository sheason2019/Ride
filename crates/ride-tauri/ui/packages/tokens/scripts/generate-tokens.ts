import fs from 'node:fs';
import path from 'node:path';
import {
  argbFromHex,
  Contrast,
  DynamicScheme,
  Hct,
  hexFromArgb,
  MaterialDynamicColors,
  Variant,
} from '@material/material-color-utilities';

const SEED_HEX = '#2563EB';
const source = Hct.fromInt(argbFromHex(SEED_HEX));

function buildPalette(isDark: boolean) {
  const fidelity = new DynamicScheme({
    sourceColorHct: source,
    variant: Variant.FIDELITY,
    contrastLevel: 0,
    isDark,
    platform: 'phone',
    specVersion: '2021',
  });

  const tonal = new DynamicScheme({
    sourceColorHct: source,
    variant: Variant.TONAL_SPOT,
    contrastLevel: 0,
    isDark,
    platform: 'phone',
    specVersion: '2025',
  });

  const mdc = new MaterialDynamicColors();
  const hexFidelity = (dc: { getArgb(s: DynamicScheme): number }) =>
    hexFromArgb(dc.getArgb(fidelity)).toUpperCase();
  const hexTonal = (dc: { getArgb(s: DynamicScheme): number }) =>
    hexFromArgb(dc.getArgb(tonal)).toUpperCase();

  // Keep brand-blue primaryContainer (#2563EB) with high-contrast #EEEFFF text as finalized in M3 spec.
  const primary = isDark ? '#B4C5FF' : '#004AC6';
  const onPrimary = isDark ? '#002A78' : '#FFFFFF';
  const primaryContainer = '#2563EB';
  const onPrimaryContainer = '#EEEFFF';

  return {
    'primary': primary,
    'on-primary': onPrimary,
    'primary-container': primaryContainer,
    'on-primary-container': onPrimaryContainer,
    'secondary': hexTonal(mdc.secondary()),
    'on-secondary': hexTonal(mdc.onSecondary()),
    'secondary-container': hexTonal(mdc.secondaryContainer()),
    'on-secondary-container': hexTonal(mdc.onSecondaryContainer()),
    'tertiary': hexTonal(mdc.tertiary()),
    'on-tertiary': hexTonal(mdc.onTertiary()),
    'tertiary-container': hexTonal(mdc.tertiaryContainer()),
    'on-tertiary-container': hexTonal(mdc.onTertiaryContainer()),
    'error': hexTonal(mdc.error()),
    'on-error': hexTonal(mdc.onError()),
    'error-container': hexTonal(mdc.errorContainer()),
    'on-error-container': hexTonal(mdc.onErrorContainer()),
    'surface': hexTonal(mdc.surface()),
    'surface-dim': hexTonal(mdc.surfaceDim()),
    'surface-bright': hexTonal(mdc.surfaceBright()),
    'on-surface': hexTonal(mdc.onSurface()),
    'on-surface-variant': hexTonal(mdc.onSurfaceVariant()),
    'surface-container-lowest': hexTonal(mdc.surfaceContainerLowest()),
    'surface-container-low': hexTonal(mdc.surfaceContainerLow()),
    'surface-container': hexTonal(mdc.surfaceContainer()),
    'surface-container-high': hexTonal(mdc.surfaceContainerHigh()),
    'surface-container-highest': hexTonal(mdc.surfaceContainerHighest()),
    'outline': hexTonal(mdc.outline()),
    'outline-variant': hexTonal(mdc.outlineVariant()),
    'inverse-surface': hexTonal(mdc.inverseSurface()),
    'inverse-on-surface': hexTonal(mdc.inverseOnSurface()),
    'inverse-primary': hexFidelity(mdc.inversePrimary()),
    'scrim': 'rgb(0 0 0 / 0.32)',
    'shadow': '#000000',
  };
}

function assertContrast(name: string, fgHex: string, bgHex: string, minRatio: number) {
  const fgTone = Hct.fromInt(argbFromHex(fgHex)).tone;
  const bgTone = Hct.fromInt(argbFromHex(bgHex)).tone;
  const ratio = Contrast.ratioOfTones(fgTone, bgTone);
  if (ratio < minRatio) {
    throw new Error(`Contrast check failed for ${name}: ${fgHex} on ${bgHex} = ${ratio.toFixed(2)} < ${minRatio}`);
  }
}

const light = buildPalette(false);
const dark = buildPalette(true);

for (const [mode, pal] of [
  ['light', light],
  ['dark', dark],
] as const) {
  assertContrast(`${mode}.primary`, pal['on-primary'], pal['primary'], 4.5);
  assertContrast(`${mode}.primary-container`, pal['on-primary-container'], pal['primary-container'], 4.5);
  assertContrast(`${mode}.secondary-container`, pal['on-secondary-container'], pal['secondary-container'], 4.5);
  assertContrast(`${mode}.surface`, pal['on-surface'], pal['surface'], 4.5);
  assertContrast(`${mode}.surface-variant`, pal['on-surface-variant'], pal['surface'], 4.5);
  assertContrast(`${mode}.error`, pal['on-error'], pal['error'], 4.5);
}

const semanticLight = {
  'success': '#1B6B3A',
  'on-success': '#FFFFFF',
  'success-container': '#C6F0D5',
  'on-success-container': '#08512A',
  'warning': '#7A4A00',
  'on-warning': '#FFFFFF',
  'warning-container': '#FFE0A6',
  'on-warning-container': '#5C3600',
  'info': '#00306E',
  'on-info': '#FFFFFF',
  'info-container': '#DBE1FF',
  'on-info-container': '#00306E',
};

const semanticDark = {
  'success': '#7FD9A1',
  'on-success': '#00391B',
  'success-container': '#0B3A22',
  'on-success-container': '#C6F0D5',
  'warning': '#F2C168',
  'on-warning': '#422600',
  'warning-container': '#4A2E00',
  'on-warning-container': '#FFE0A6',
  'info': '#B4C5FF',
  'on-info': '#002A78',
  'info-container': '#23346E',
  'on-info-container': '#DBE1FF',
};

const typeScale = [
  ['display-large', 57, 64, 400, -0.25, 'brand'],
  ['display-medium', 45, 52, 400, 0, 'brand'],
  ['display-small', 36, 44, 400, 0, 'brand'],
  ['headline-large', 32, 40, 400, 0, 'brand'],
  ['headline-medium', 28, 36, 400, 0, 'brand'],
  ['headline-small', 24, 32, 400, 0, 'brand'],
  ['title-large', 22, 28, 400, 0, 'brand'],
  ['title-medium', 16, 24, 500, 0, 'plain'],
  ['title-small', 14, 21, 500, 0, 'plain'],
  ['body-large', 16, 24, 400, 0, 'plain'],
  ['body-medium', 14, 21, 400, 0, 'plain'],
  ['body-small', 12, 18, 400, 0, 'plain'],
  ['label-large', 14, 20, 500, 0, 'plain'],
  ['label-medium', 12, 18, 500, 0, 'plain'],
  ['label-small', 11, 16, 500, 0, 'plain'],
] as const;

const shapes = {
  'none': '0px',
  'extra-small': '4px',
  'small': '8px',
  'medium': '12px',
  'large': '16px',
  'large-increased': '20px',
  'extra-large': '28px',
  'extra-large-increased': '32px',
  'extra-extra-large': '48px',
  'full': '9999px',
};

const elevations = {
  level0: 'none',
  level1: '0 1px 2px 0 rgb(0 0 0 / 0.30), 0 1px 3px 1px rgb(0 0 0 / 0.15)',
  level2: '0 1px 2px 0 rgb(0 0 0 / 0.30), 0 2px 6px 2px rgb(0 0 0 / 0.15)',
  level3: '0 4px 8px 3px rgb(0 0 0 / 0.15), 0 1px 3px 0 rgb(0 0 0 / 0.30)',
  level4: '0 6px 10px 4px rgb(0 0 0 / 0.15), 0 2px 3px 0 rgb(0 0 0 / 0.30)',
  level5: '0 8px 12px 6px rgb(0 0 0 / 0.15), 0 4px 4px 0 rgb(0 0 0 / 0.30)',
};

const spacing = {
  space0: '0px',
  space25: '2px',
  space50: '4px',
  space75: '6px',
  space100: '8px',
  space125: '10px',
  space150: '12px',
  space175: '14px',
  space200: '16px',
  space250: '20px',
  space300: '24px',
  space400: '32px',
  space450: '36px',
  space500: '40px',
  space600: '48px',
  space700: '56px',
  space800: '64px',
  space900: '72px',
};

const formatVars = (entries: Array<[string, string]>, indent = '  ') =>
  entries.map(([k, v]) => `${indent}${k}: ${v};`).join('\n');

const lightColorVars = Object.entries(light).map(([k, v]) => [`--md-sys-color-${k}`, v] as [string, string]);
const lightSemanticVars = Object.entries(semanticLight).map(
  ([k, v]) => [`--ride-semantic-${k}`, v] as [string, string],
);
const darkColorVars = Object.entries(dark).map(([k, v]) => [`--md-sys-color-${k}`, v] as [string, string]);
const darkSemanticVars = Object.entries(semanticDark).map(
  ([k, v]) => [`--ride-semantic-${k}`, v] as [string, string],
);

const typeVars: Array<[string, string]> = [
  [
    '--md-ref-typeface-plain',
    '"PingFang SC", "SF Pro Text", "Segoe UI Variable", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif',
  ],
  [
    '--md-ref-typeface-brand',
    '"PingFang SC", "SF Pro Display", "Segoe UI Variable", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif',
  ],
  [
    '--md-ref-typeface-mono',
    '"SF Mono", "JetBrains Mono", "Cascadia Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
  ],
];

for (const [role, size, lineHeight, weight, tracking, face] of typeScale) {
  const fontVar = face === 'brand' ? 'var(--md-ref-typeface-brand)' : 'var(--md-ref-typeface-plain)';
  const emphasizedWeight = weight === 400 ? 500 : 700;
  typeVars.push(
    [`--md-sys-typescale-${role}-font`, fontVar],
    [`--md-sys-typescale-${role}-size`, `${size / 16}rem`],
    [`--md-sys-typescale-${role}-line-height`, `${lineHeight / 16}rem`],
    [`--md-sys-typescale-${role}-weight`, String(weight)],
    [`--md-sys-typescale-${role}-emphasized-weight`, String(emphasizedWeight)],
    [`--md-sys-typescale-${role}-tracking`, tracking === 0 ? '0' : `${tracking / size}em`],
  );
}

const shapeVars = Object.entries(shapes).map(([k, v]) => [`--md-sys-shape-corner-${k}`, v] as [string, string]);
const elevationVars = Object.entries(elevations).map(([k, v]) => [`--md-sys-elevation-${k}`, v] as [string, string]);
const spaceVars = Object.entries(spacing).map(([k, v]) => [`--md-sys-measurement-${k}`, v] as [string, string]);

const stateAndMotionVars: Array<[string, string]> = [
  ['--md-sys-state-hover-state-layer-opacity', '0.08'],
  ['--md-sys-state-focus-state-layer-opacity', '0.10'],
  ['--md-sys-state-pressed-state-layer-opacity', '0.10'],
  ['--md-sys-state-dragged-state-layer-opacity', '0.16'],
  ['--md-sys-state-focus-indicator-thickness', '3px'],
  ['--md-sys-state-focus-indicator-outer-offset', '2px'],
  ['--md-sys-state-focus-indicator-inner-offset', '-3px'],
  ['--md-sys-motion-spring-fast-spatial', 'cubic-bezier(0.42, 1.67, 0.21, 0.90)'],
  ['--md-sys-motion-spring-fast-spatial-duration', '350ms'],
  ['--md-sys-motion-spring-default-spatial', 'cubic-bezier(0.38, 1.21, 0.22, 1.00)'],
  ['--md-sys-motion-spring-default-spatial-duration', '500ms'],
  ['--md-sys-motion-spring-slow-spatial', 'cubic-bezier(0.39, 1.29, 0.35, 0.98)'],
  ['--md-sys-motion-spring-slow-spatial-duration', '650ms'],
  ['--md-sys-motion-spring-fast-effects', 'cubic-bezier(0.31, 0.94, 0.34, 1.00)'],
  ['--md-sys-motion-spring-fast-effects-duration', '150ms'],
  ['--md-sys-motion-spring-default-effects', 'cubic-bezier(0.34, 0.80, 0.34, 1.00)'],
  ['--md-sys-motion-spring-default-effects-duration', '200ms'],
  ['--md-sys-motion-spring-slow-effects', 'cubic-bezier(0.34, 0.88, 0.34, 1.00)'],
  ['--md-sys-motion-spring-slow-effects-duration', '300ms'],
  ['--inset-top', 'env(safe-area-inset-top, 0px)'],
  ['--inset-right', 'env(safe-area-inset-right, 0px)'],
  ['--inset-bottom', 'env(safe-area-inset-bottom, 0px)'],
  ['--inset-left', 'env(safe-area-inset-left, 0px)'],
  ['--keyboard-height', '0px'],
];

const css = `/* Auto-generated by @ride/tokens/scripts/generate-tokens.ts using @material/material-color-utilities */
/* Seed: ${SEED_HEX} | Primary: FIDELITY | Neutral & Surfaces: TONAL_SPOT (2025) */

:root {
  color-scheme: light;
${formatVars([
  ...lightColorVars,
  ...lightSemanticVars,
  ...typeVars,
  ...shapeVars,
  ...elevationVars,
  ...spaceVars,
  ...stateAndMotionVars,
])}
}

:root[data-theme="dark"] {
  color-scheme: dark;
${formatVars([...darkColorVars, ...darkSemanticVars])}
}

@media (prefers-color-scheme: dark) {
  :root[data-theme="system"],
  :root:not([data-theme]) {
    color-scheme: dark;
${formatVars([...darkColorVars, ...darkSemanticVars], '    ')}
  }
}

@media (prefers-reduced-motion: reduce) {
  :root {
    --md-sys-motion-spring-fast-spatial-duration: 0s;
    --md-sys-motion-spring-default-spatial-duration: 0s;
    --md-sys-motion-spring-slow-spatial-duration: 0s;
    --md-sys-motion-spring-fast-effects-duration: 0s;
    --md-sys-motion-spring-default-effects-duration: 0s;
    --md-sys-motion-spring-slow-effects-duration: 0s;
  }
}

html, body {
  margin: 0;
  padding: 0;
  background-color: var(--md-sys-color-surface);
  color: var(--md-sys-color-on-surface);
  font-family: var(--md-ref-typeface-plain);
  font-size: var(--md-sys-typescale-body-medium-size);
  line-height: 1.5;
  letter-spacing: 0;
  text-spacing-trim: normal;
  text-autospace: normal;
  line-break: strict;
  -webkit-font-smoothing: antialiased;
}

.tabular-nums {
  font-variant-numeric: tabular-nums;
}
`;

const srcDir = path.resolve(import.meta.dirname, '../src');
fs.mkdirSync(srcDir, { recursive: true });
fs.writeFileSync(path.join(srcDir, 'tokens.css'), css, 'utf8');

const tsOut = `// Auto-generated by @ride/tokens/scripts/generate-tokens.ts

export const SEED_COLOR = ${JSON.stringify(SEED_HEX)} as const;

export const LIGHT_TOKENS: Record<string, string> = ${JSON.stringify(
  Object.fromEntries([
    ...lightColorVars,
    ...lightSemanticVars,
  ]),
  null,
  2,
)};

export const DARK_TOKENS: Record<string, string> = ${JSON.stringify(
  Object.fromEntries([
    ...darkColorVars,
    ...darkSemanticVars,
  ]),
  null,
  2,
)};

export const STATIC_TOKENS: Record<string, string> = ${JSON.stringify(
  Object.fromEntries([
    ...typeVars,
    ...shapeVars,
    ...elevationVars,
    ...spaceVars,
    ...stateAndMotionVars,
  ]),
  null,
  2,
)};

export type ResolvedThemeMode = 'light' | 'dark';
export type ThemePreference = 'system' | 'light' | 'dark';

export function getThemeTokenSnapshot(mode: ResolvedThemeMode): Record<string, string> {
  return {
    ...STATIC_TOKENS,
    ...(mode === 'dark' ? DARK_TOKENS : LIGHT_TOKENS),
  };
}
`;

fs.writeFileSync(path.join(srcDir, 'index.ts'), tsOut, 'utf8');
console.log('Generated M3 tokens successfully.');
console.log('Light surface ladder:', {
  lowest: light['surface-container-lowest'],
  low: light['surface-container-low'],
  default: light['surface-container'],
  high: light['surface-container-high'],
  highest: light['surface-container-highest'],
  secondaryContainer: light['secondary-container'],
  onSecondaryContainer: light['on-secondary-container'],
});
console.log('Dark surface ladder:', {
  lowest: dark['surface-container-lowest'],
  low: dark['surface-container-low'],
  default: dark['surface-container'],
  high: dark['surface-container-high'],
  highest: dark['surface-container-highest'],
  secondaryContainer: dark['secondary-container'],
  onSecondaryContainer: dark['on-secondary-container'],
});
