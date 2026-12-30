import fs from 'node:fs';
import path from 'node:path';
import { argbFromHex, Contrast, DynamicScheme, Hct, hexFromArgb, MaterialDynamicColors, Variant } from '@material/material-color-utilities';

import { SEED_COLOR } from '../src/seed';

const SEED_HEX = SEED_COLOR;
const source = Hct.fromInt(argbFromHex(SEED_HEX));

function assertContrast(name: string, fgHex: string, bgHex: string, minRatio: number) {
  const fgTone = Hct.fromInt(argbFromHex(fgHex)).tone;
  const bgTone = Hct.fromInt(argbFromHex(bgHex)).tone;
  const ratio = Contrast.ratioOfTones(fgTone, bgTone);
  if (ratio < minRatio) {
    throw new Error(`Contrast check failed for ${name}: ${fgHex} on ${bgHex} = ${ratio.toFixed(2)} < ${minRatio}`);
  }
}

function buildSchemeChecks(isDark: boolean) {
  const tonal = new DynamicScheme({
    sourceColorHct: source,
    variant: Variant.TONAL_SPOT,
    contrastLevel: 0,
    isDark,
    platform: 'phone',
    specVersion: '2025',
  });
  const mdc = new MaterialDynamicColors();
  const hex = (dc: { getArgb(s: DynamicScheme): number }) => hexFromArgb(dc.getArgb(tonal)).toUpperCase();
  return {
    error: hex(mdc.error()),
    onError: hex(mdc.onError()),
  };
}

const lightChecks = buildSchemeChecks(false);
const darkChecks = buildSchemeChecks(true);

const LIGHT_VARS: Array<[string, string]> = [
  // shadcn/ui semantic variables (Light: cool porcelain mist + #2563EB)
  ['--background', '#f5f7fc'],
  ['--foreground', '#141722'],
  ['--card', 'rgb(255 255 255 / 0.76)'],
  ['--card-foreground', '#141722'],
  ['--popover', 'var(--glass-overlay-bg)'],
  ['--popover-foreground', '#141722'],
  ['--primary', '#2563eb'],
  ['--primary-foreground', '#ffffff'],
  ['--secondary', '#e7ecf7'],
  ['--secondary-foreground', '#27324a'],
  ['--muted', '#eceff8'],
  ['--muted-foreground', '#4a5268'],
  ['--accent', 'rgb(37 99 235 / 0.08)'],
  ['--accent-foreground', '#1d4ed8'],
  ['--destructive', '#dc2626'],
  ['--destructive-foreground', '#ffffff'],
  ['--border', 'rgb(15 23 42 / 0.09)'],
  ['--input', 'rgb(255 255 255 / 0.85)'],
  ['--ring', 'rgb(37 99 235 / 0.45)'],

  // Streamdown & Sidebar semantic variables
  ['--sidebar', 'rgb(235 242 254 / 0.56)'],
  ['--sidebar-foreground', '#141722'],
  ['--sidebar-primary', '#2563eb'],
  ['--sidebar-primary-foreground', '#ffffff'],
  ['--sidebar-accent', 'rgb(37 99 235 / 0.10)'],
  ['--sidebar-accent-foreground', '#1e40af'],
  ['--sidebar-border', 'rgb(37 99 235 / 0.14)'],
  ['--sidebar-ring', 'rgb(37 99 235 / 0.40)'],

  // Cathedral Stained Glass Caustics (Light)
  ['--ride-caustic-cobalt', 'rgb(37 99 235 / 0.08)'],
  ['--ride-caustic-amber', 'rgb(217 119 6 / 0.055)'],
  ['--ride-caustic-amethyst', 'rgb(124 58 237 / 0.045)'],
  ['--ride-caustic-vibrant-cobalt', 'rgb(37 99 235 / 0.10)'],
  ['--ride-caustic-vibrant-amber', 'rgb(217 119 6 / 0.07)'],
  ['--ride-caustic-vibrant-amethyst', 'rgb(124 58 237 / 0.06)'],

  // Lead-line framing (Light)
  ['--glass-lead-line', 'rgb(15 23 42 / 0.11)'],
  ['--glass-lead-line-subtle', 'rgb(15 23 42 / 0.07)'],

  // Inside-pane controls, fields, insets & modal scrim (Light)
  ['--glass-control-bg', 'rgb(15 23 42 / 0.048)'],
  ['--glass-control-hover-bg', 'rgb(15 23 42 / 0.10)'],
  ['--glass-control-active-bg', 'rgb(15 23 42 / 0.16)'],
  ['--glass-control-selected-bg', 'rgb(255 255 255 / 0.86)'],
  ['--glass-primary-hover-bg', '#1d4ed8'],
  ['--glass-primary-active-bg', '#1e40af'],
  ['--glass-row-hover-bg', 'rgb(15 23 42 / 0.045)'],
  ['--glass-row-active-bg', 'rgb(15 23 42 / 0.085)'],
  ['--glass-field-bg', 'rgb(255 255 255 / 0.56)'],
  ['--glass-field-hover-bg', 'rgb(255 255 255 / 0.72)'],
  ['--glass-field-focus-bg', 'rgb(255 255 255 / 0.88)'],
  ['--glass-field-border', 'rgb(15 23 42 / 0.11)'],
  ['--glass-inset-bg', 'rgb(15 23 42 / 0.028)'],
  ['--glass-scrim-bg', 'rgb(10 15 28 / 0.32)'],
  ['--glass-backdrop-scrim', 'blur(32px)'],
  ['--glass-scrim-content-blur', 'blur(20px)'],

  // Glass backdrop tiers (Light): utilities reference these so the
  // mobile-alpha tier can switch every blur off with one override block.
  ['--glass-backdrop-enabled', '1'],
  ['--glass-backdrop-subtle', 'blur(22px) saturate(150%)'],
  ['--glass-backdrop-surface', 'blur(20px) saturate(160%)'],
  ['--glass-backdrop-canvas', 'blur(18px) saturate(145%)'],
  ['--glass-backdrop-cobalt', 'blur(24px) saturate(165%)'],
  ['--glass-backdrop-vellum', 'blur(22px) saturate(155%)'],
  ['--glass-backdrop-pane', 'blur(20px) saturate(160%)'],

  // Base 3-tier Glassmorphism tokens (Light)
  ['--glass-subtle-bg', 'rgb(248 250 255 / 0.60)'],
  ['--glass-subtle-border', 'rgb(15 23 42 / 0.07)'],
  ['--glass-surface-bg', 'rgb(255 255 255 / 0.70)'],
  ['--glass-surface-border', 'rgb(15 23 42 / 0.08)'],
  ['--glass-surface-shadow', '0 1px 2px rgb(15 23 42 / 0.04), 0 8px 24px -4px rgb(15 23 42 / 0.06)'],
  ['--glass-fallback-bg', '#ffffff'],

  // Cathedral Stained Glass Pane Palette (Light)
  ['--glass-pane-canvas-bg', 'rgb(246 248 255 / 0.38)'],
  ['--glass-pane-canvas-border', 'rgb(15 23 42 / 0.07)'],
  ['--glass-pane-canvas-fallback', '#f5f7fc'],

  ['--glass-pane-cobalt-bg', 'rgb(209 226 255 / 0.80)'],
  ['--glass-pane-cobalt-border', 'rgb(37 99 235 / 0.22)'],
  ['--glass-pane-cobalt-fallback', '#d8e6fe'],

  ['--glass-pane-vellum-bg', 'rgb(252 253 255 / 0.66)'],
  ['--glass-pane-vellum-border', 'rgb(15 23 42 / 0.10)'],
  ['--glass-pane-vellum-shadow', '0 1px 2px rgb(15 23 42 / 0.04), 0 10px 28px -8px rgb(15 23 42 / 0.07)'],
  ['--glass-pane-vellum-fallback', '#f9fafe'],

  ['--glass-pane-card-bg', 'rgb(250 251 255 / 0.72)'],
  ['--glass-pane-card-hover-bg', 'rgb(255 255 255 / 0.88)'],
  ['--glass-pane-card-active-bg', 'rgb(241 245 252 / 0.94)'],
  ['--glass-pane-card-shadow', '0 10px 32px -8px rgb(15 23 42 / 0.12), 0 2px 8px -2px rgb(15 23 42 / 0.06)'],
  ['--glass-pane-card-backdrop', 'blur(24px) saturate(160%)'],
  ['--glass-pane-card-hover-backdrop', 'blur(32px) saturate(185%)'],
  ['--glass-pane-card-active-backdrop', 'blur(16px) saturate(195%)'],
  ['--glass-pane-card-fallback', '#fafbff'],
  // Unified floating overlay surface (Light): single semantic opacity +
  // soft plain blur shared by menus, popovers, selects, drawers, dialogs,
  // toasts, tooltips, slash menus, and floating top-bar FABs.
  ['--glass-overlay-opacity', '0.92'],
  ['--glass-overlay-hover-opacity', '0.97'],
  ['--glass-overlay-active-opacity', '0.98'],
  ['--glass-overlay-rgb', '250 251 255'],
  ['--glass-overlay-hover-rgb', '255 255 255'],
  ['--glass-overlay-active-rgb', '241 245 252'],
  ['--glass-overlay-bg', 'rgb(var(--glass-overlay-rgb) / var(--glass-overlay-opacity))'],
  ['--glass-overlay-hover-bg', 'rgb(var(--glass-overlay-hover-rgb) / var(--glass-overlay-hover-opacity))'],
  ['--glass-overlay-active-bg', 'rgb(var(--glass-overlay-active-rgb) / var(--glass-overlay-active-opacity))'],
  ['--glass-overlay-shadow', 'var(--glass-pane-card-shadow)'],
  ['--glass-overlay-backdrop', 'blur(18px)'],
  ['--glass-overlay-fallback', 'var(--glass-pane-card-fallback)'],

  ['--glass-pane-amber-bg', 'rgb(254 240 206 / 0.72)'],
  ['--glass-pane-amber-border', 'rgb(217 119 6 / 0.25)'],
  ['--glass-pane-amber-fallback', '#fef6e3'],

  ['--glass-pane-emerald-bg', 'rgb(236 250 242 / 0.66)'],
  ['--glass-pane-emerald-border', 'rgb(16 185 129 / 0.23)'],
  ['--glass-pane-emerald-fallback', '#ecfaf2'],

  ['--glass-pane-amethyst-bg', 'rgb(245 241 254 / 0.62)'],
  ['--glass-pane-amethyst-border', 'rgb(124 58 237 / 0.19)'],
  ['--glass-pane-amethyst-fallback', '#f4effe'],

  ['--glass-pane-rose-bg', 'rgb(254 230 235 / 0.72)'],
  ['--glass-pane-rose-border', 'rgb(225 29 72 / 0.24)'],
  ['--glass-pane-rose-fallback', '#fef1f3'],

  // Extended semantic & code block tokens (Light)
  ['--ride-semantic-success', '#1B6B3A'],
  ['--ride-semantic-warning', '#b45309'],
  ['--ride-semantic-info', '#1d4ed8'],
  ['--ride-code-bg', 'rgb(15 23 42 / 0.048)'],

  // Minimal M3 compat tokens (L2 sandboxes)
  ['--md-sys-color-primary', '#004AC6'],
  ['--md-sys-color-on-primary', '#FFFFFF'],
  ['--md-sys-color-secondary-container', '#dfe8fc'],
  ['--md-sys-color-on-secondary-container', '#18233d'],
  ['--md-sys-color-error', lightChecks.error.toLowerCase()],
  ['--md-sys-color-surface', '#f5f7fc'],
  ['--md-sys-color-on-surface', '#141722'],
  ['--md-sys-color-on-surface-variant', '#4a5166'],
  ['--md-sys-color-surface-container-low', '#eef1f9'],
  ['--md-sys-color-surface-container', 'rgb(241 245 252 / 0.86)'],
  ['--md-sys-color-outline', '#737a8e'],
  ['--md-sys-color-outline-variant', '#cbd2e1'],
];

const DARK_VARS: Array<[string, string]> = [
  ['--background', '#0a0d14'],
  ['--foreground', '#eef2fb'],
  ['--card', 'rgb(20 26 42 / 0.74)'],
  ['--card-foreground', '#eef2fb'],
  ['--popover', 'var(--glass-overlay-bg)'],
  ['--popover-foreground', '#eef2fb'],
  ['--primary', '#60a5fa'],
  ['--primary-foreground', '#09152b'],
  ['--secondary', '#1b2234'],
  ['--secondary-foreground', '#dbe3f5'],
  ['--muted', '#161c2c'],
  ['--muted-foreground', '#b8c2d8'],
  ['--accent', 'rgb(96 165 250 / 0.16)'],
  ['--accent-foreground', '#bfdbfe'],
  ['--destructive', '#f87171'],
  ['--destructive-foreground', '#1e0808'],
  ['--border', 'rgb(255 255 255 / 0.11)'],
  ['--input', 'rgb(20 26 42 / 0.85)'],
  ['--ring', 'rgb(96 165 250 / 0.50)'],

  ['--sidebar', 'rgb(16 25 44 / 0.52)'],
  ['--sidebar-foreground', '#eef2fb'],
  ['--sidebar-primary', '#60a5fa'],
  ['--sidebar-primary-foreground', '#09152b'],
  ['--sidebar-accent', 'rgb(96 165 250 / 0.16)'],
  ['--sidebar-accent-foreground', '#dbeafe'],
  ['--sidebar-border', 'rgb(147 197 253 / 0.14)'],
  ['--sidebar-ring', 'rgb(96 165 250 / 0.45)'],

  ['--ride-caustic-cobalt', 'rgb(59 130 246 / 0.12)'],
  ['--ride-caustic-amber', 'rgb(245 158 11 / 0.075)'],
  ['--ride-caustic-amethyst', 'rgb(139 92 246 / 0.085)'],
  ['--ride-caustic-vibrant-cobalt', 'rgb(59 130 246 / 0.14)'],
  ['--ride-caustic-vibrant-amber', 'rgb(245 158 11 / 0.085)'],
  ['--ride-caustic-vibrant-amethyst', 'rgb(139 92 246 / 0.095)'],

  ['--glass-lead-line', 'rgb(255 255 255 / 0.12)'],
  ['--glass-lead-line-subtle', 'rgb(255 255 255 / 0.08)'],

  // Inside-pane controls, fields, insets & modal scrim (Dark)
  ['--glass-control-bg', 'rgb(255 255 255 / 0.065)'],
  ['--glass-control-hover-bg', 'rgb(255 255 255 / 0.125)'],
  ['--glass-control-active-bg', 'rgb(255 255 255 / 0.185)'],
  ['--glass-control-selected-bg', 'rgb(255 255 255 / 0.15)'],
  ['--glass-primary-hover-bg', '#7cb6fb'],
  ['--glass-primary-active-bg', '#3b82f6'],
  ['--glass-row-hover-bg', 'rgb(255 255 255 / 0.065)'],
  ['--glass-row-active-bg', 'rgb(255 255 255 / 0.115)'],
  ['--glass-field-bg', 'rgb(15 20 34 / 0.42)'],
  ['--glass-field-hover-bg', 'rgb(18 24 40 / 0.56)'],
  ['--glass-field-focus-bg', 'rgb(20 27 46 / 0.72)'],
  ['--glass-field-border', 'rgb(255 255 255 / 0.12)'],
  ['--glass-inset-bg', 'rgb(255 255 255 / 0.035)'],
  ['--glass-scrim-bg', 'rgb(4 7 15 / 0.52)'],
  ['--glass-backdrop-scrim', 'blur(32px)'],
  ['--glass-scrim-content-blur', 'blur(20px)'],

  ['--glass-backdrop-enabled', '1'],
  ['--glass-backdrop-subtle', 'blur(22px) saturate(150%)'],
  ['--glass-backdrop-surface', 'blur(20px) saturate(160%)'],
  ['--glass-backdrop-canvas', 'blur(18px) saturate(145%)'],
  ['--glass-backdrop-cobalt', 'blur(24px) saturate(165%)'],
  ['--glass-backdrop-vellum', 'blur(22px) saturate(155%)'],
  ['--glass-backdrop-pane', 'blur(20px) saturate(160%)'],

  ['--glass-subtle-bg', 'rgb(17 21 34 / 0.60)'],
  ['--glass-subtle-border', 'rgb(255 255 255 / 0.085)'],
  ['--glass-surface-bg', 'rgb(22 27 44 / 0.70)'],
  ['--glass-surface-border', 'rgb(255 255 255 / 0.11)'],
  ['--glass-surface-shadow', '0 1px 2px rgb(0 0 0 / 0.28), 0 12px 28px -6px rgb(0 0 0 / 0.36)'],
  ['--glass-fallback-bg', '#141926'],

  ['--glass-pane-canvas-bg', 'rgb(12 16 26 / 0.26)'],
  ['--glass-pane-canvas-border', 'rgb(255 255 255 / 0.085)'],
  ['--glass-pane-canvas-fallback', '#0a0d14'],

  ['--glass-pane-cobalt-bg', 'rgb(30 58 110 / 0.72)'],
  ['--glass-pane-cobalt-border', 'rgb(147 197 253 / 0.24)'],
  ['--glass-pane-cobalt-fallback', '#182c51'],

  ['--glass-pane-vellum-bg', 'rgb(18 22 34 / 0.64)'],
  ['--glass-pane-vellum-border', 'rgb(255 255 255 / 0.11)'],
  ['--glass-pane-vellum-shadow', '0 1px 2px rgb(0 0 0 / 0.28), 0 14px 32px -10px rgb(0 0 0 / 0.42)'],
  ['--glass-pane-vellum-fallback', '#131826'],

  ['--glass-pane-card-bg', 'rgb(20 26 42 / 0.72)'],
  ['--glass-pane-card-hover-bg', 'rgb(32 40 62 / 0.84)'],
  ['--glass-pane-card-active-bg', 'rgb(40 50 76 / 0.90)'],
  ['--glass-pane-card-shadow', '0 14px 38px -10px rgb(0 0 0 / 0.48), 0 2px 10px -2px rgb(0 0 0 / 0.28)'],
  ['--glass-pane-card-backdrop', 'blur(24px) saturate(160%)'],
  ['--glass-pane-card-hover-backdrop', 'blur(32px) saturate(185%)'],
  ['--glass-pane-card-active-backdrop', 'blur(16px) saturate(195%)'],
  ['--glass-pane-card-fallback', '#141926'],
  ['--glass-overlay-opacity', '0.92'],
  ['--glass-overlay-hover-opacity', '0.96'],
  ['--glass-overlay-active-opacity', '0.98'],
  ['--glass-overlay-rgb', '20 26 42'],
  ['--glass-overlay-hover-rgb', '32 40 62'],
  ['--glass-overlay-active-rgb', '40 50 76'],
  ['--glass-overlay-bg', 'rgb(var(--glass-overlay-rgb) / var(--glass-overlay-opacity))'],
  ['--glass-overlay-hover-bg', 'rgb(var(--glass-overlay-hover-rgb) / var(--glass-overlay-hover-opacity))'],
  ['--glass-overlay-active-bg', 'rgb(var(--glass-overlay-active-rgb) / var(--glass-overlay-active-opacity))'],
  ['--glass-overlay-shadow', 'var(--glass-pane-card-shadow)'],
  ['--glass-overlay-backdrop', 'blur(18px)'],
  ['--glass-overlay-fallback', 'var(--glass-pane-card-fallback)'],

  ['--glass-pane-amber-bg', 'rgb(64 40 12 / 0.68)'],
  ['--glass-pane-amber-border', 'rgb(251 191 36 / 0.26)'],
  ['--glass-pane-amber-fallback', '#291d0e'],

  ['--glass-pane-emerald-bg', 'rgb(13 36 27 / 0.60)'],
  ['--glass-pane-emerald-border', 'rgb(52 211 153 / 0.24)'],
  ['--glass-pane-emerald-fallback', '#0f251c'],

  ['--glass-pane-amethyst-bg', 'rgb(28 21 46 / 0.58)'],
  ['--glass-pane-amethyst-border', 'rgb(167 139 250 / 0.22)'],
  ['--glass-pane-amethyst-fallback', '#1c162e'],

  ['--glass-pane-rose-bg', 'rgb(70 19 32 / 0.68)'],
  ['--glass-pane-rose-border', 'rgb(251 113 133 / 0.26)'],
  ['--glass-pane-rose-fallback', '#2d121a'],

  ['--ride-semantic-success', '#7FD9A1'],
  ['--ride-semantic-warning', '#fbbf24'],
  ['--ride-semantic-info', '#93c5fd'],
  ['--ride-code-bg', 'rgb(255 255 255 / 0.055)'],

  ['--md-sys-color-primary', '#b4c5ff'],
  ['--md-sys-color-on-primary', '#002a78'],
  ['--md-sys-color-secondary-container', '#1f2b47'],
  ['--md-sys-color-on-secondary-container', '#e2eafb'],
  ['--md-sys-color-error', darkChecks.error.toLowerCase()],
  ['--md-sys-color-surface', '#0a0d14'],
  ['--md-sys-color-on-surface', '#eef2fb'],
  ['--md-sys-color-on-surface-variant', '#bec8de'],
  ['--md-sys-color-surface-container-low', '#121723'],
  ['--md-sys-color-surface-container', 'rgb(22 27 42 / 0.84)'],
  ['--md-sys-color-outline', '#8e99b2'],
  ['--md-sys-color-outline-variant', 'rgb(255 255 255 / 0.12)'],
];

// Native-vibrancy tier (macOS HudWindow / Windows Acrylic, non-fullscreen):
// balanced translucent tint so the OS frosted glass breathes through cleanly
// while maintaining accessible text contrast on cards and surfaces.
const VIBRANCY_LIGHT_VARS: Array<[string, string]> = [
  ['--ride-vibrancy-canvas-tint', 'rgb(245 248 255 / 0.46)'],
  ['--ride-caustic-vibrant-cobalt', 'rgb(37 99 235 / 0.055)'],
  ['--ride-caustic-vibrant-amethyst', 'rgb(124 58 237 / 0.028)'],
  ['--ride-caustic-vibrant-amber', 'rgb(217 119 6 / 0.032)'],
  ['--glass-subtle-bg', 'rgb(250 252 255 / 0.44)'],
  ['--glass-surface-bg', 'rgb(252 253 255 / 0.56)'],
  ['--glass-pane-canvas-bg', 'rgb(255 255 255 / 0.14)'],
  ['--glass-pane-cobalt-bg', 'rgb(196 218 255 / 0.72)'],
  ['--glass-pane-vellum-bg', 'rgb(252 253 255 / 0.56)'],
  ['--glass-control-hover-bg', 'rgb(15 23 42 / 0.105)'],
  ['--glass-control-active-bg', 'rgb(15 23 42 / 0.165)'],
  ['--glass-pane-card-bg', 'rgb(252 253 255 / 0.68)'],
  ['--glass-pane-card-hover-bg', 'rgb(255 255 255 / 0.80)'],
  ['--glass-pane-card-active-bg', 'rgb(242 246 254 / 0.88)'],
  ['--glass-pane-card-shadow', '0 10px 32px -8px rgb(15 23 42 / 0.12), 0 2px 8px -2px rgb(15 23 42 / 0.06)'],
  ['--glass-pane-card-backdrop', 'blur(28px) saturate(165%)'],
  ['--glass-pane-amber-bg', 'rgb(254 238 198 / 0.58)'],
  ['--glass-pane-emerald-bg', 'rgb(220 248 232 / 0.56)'],
  ['--glass-pane-amethyst-bg', 'rgb(238 230 255 / 0.50)'],
  ['--glass-pane-rose-bg', 'rgb(254 226 232 / 0.58)'],
  ['--glass-field-bg', 'rgb(255 255 255 / 0.58)'],
  ['--glass-field-focus-bg', 'rgb(255 255 255 / 0.86)'],
];

const VIBRANCY_DARK_VARS: Array<[string, string]> = [
  ['--ride-vibrancy-canvas-tint', 'rgb(12 16 26 / 0.44)'],
  ['--ride-caustic-vibrant-cobalt', 'rgb(59 130 246 / 0.075)'],
  ['--ride-caustic-vibrant-amethyst', 'rgb(139 92 246 / 0.04)'],
  ['--ride-caustic-vibrant-amber', 'rgb(245 158 11 / 0.045)'],
  ['--glass-subtle-bg', 'rgb(22 28 44 / 0.52)'],
  ['--glass-surface-bg', 'rgb(22 28 44 / 0.62)'],
  ['--glass-pane-canvas-bg', 'rgb(10 14 24 / 0.14)'],
  ['--glass-pane-cobalt-bg', 'rgb(34 66 126 / 0.68)'],
  ['--glass-pane-vellum-bg', 'rgb(18 23 36 / 0.58)'],
  ['--glass-control-hover-bg', 'rgb(255 255 255 / 0.135)'],
  ['--glass-control-active-bg', 'rgb(255 255 255 / 0.20)'],
  ['--glass-pane-card-bg', 'rgb(22 28 45 / 0.72)'],
  ['--glass-pane-card-hover-bg', 'rgb(34 44 70 / 0.82)'],
  ['--glass-pane-card-active-bg', 'rgb(42 54 84 / 0.90)'],
  ['--glass-pane-card-shadow', '0 14px 38px -10px rgb(0 0 0 / 0.48), 0 2px 10px -2px rgb(0 0 0 / 0.28)'],
  ['--glass-pane-card-backdrop', 'blur(28px) saturate(160%)'],
  ['--glass-pane-amber-bg', 'rgb(72 44 12 / 0.60)'],
  ['--glass-pane-emerald-bg', 'rgb(14 54 38 / 0.60)'],
  ['--glass-pane-amethyst-bg', 'rgb(40 26 68 / 0.54)'],
  ['--glass-pane-rose-bg', 'rgb(78 20 34 / 0.62)'],
  ['--glass-field-bg', 'rgb(255 255 255 / 0.08)'],
  ['--glass-field-focus-bg', 'rgb(255 255 255 / 0.14)'],
];

// Mobile-alpha tier (Android/iOS WebView): no backdrop-filter at all —
// layering comes from alpha steps and tint alone, never from blur passes.
// The single exception is floating overlays (--glass-overlay-*): one small
// soft plain blur keeps page text behind menus/popovers/drawers/dialogs
// unreadable; their semantic opacity comes from the theme blocks above.
const MOBILE_ALPHA_VARS: Array<[string, string]> = [
  ['--glass-backdrop-enabled', '0'],
  ['--glass-backdrop-subtle', 'none'],
  ['--glass-backdrop-surface', 'none'],
  ['--glass-backdrop-canvas', 'none'],
  ['--glass-backdrop-cobalt', 'none'],
  ['--glass-backdrop-vellum', 'none'],
  ['--glass-backdrop-pane', 'none'],
  ['--glass-pane-card-backdrop', 'none'],
  ['--glass-pane-card-hover-backdrop', 'none'],
  ['--glass-pane-card-active-backdrop', 'none'],
  ['--glass-overlay-backdrop', 'blur(18px)'],
  ['--glass-backdrop-scrim', 'none'],
  ['--glass-scrim-content-blur', 'none'],
];

const STATIC_VARS: Array<[string, string]> = [
  ['--radius', '0.75rem'],
  ['--font-sans', '"PingFang SC", "SF Pro Text", "Segoe UI Variable", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif'],
  ['--md-ref-typeface-brand', '"PingFang SC", "SF Pro Display", "Segoe UI Variable", "Microsoft YaHei", "Noto Sans SC", system-ui, sans-serif'],
  ['--font-mono', '"JetBrains Mono", "SF Mono", "Cascadia Mono", ui-monospace, SFMono-Regular, Menlo, Consolas, monospace'],
  ['--md-sys-typescale-body-large-size', '1rem'],
  ['--md-sys-typescale-body-medium-size', '0.875rem'],
  ['--safe-area-top', '0px'],
  ['--safe-area-right', '0px'],
  ['--safe-area-bottom', '0px'],
  ['--safe-area-left', '0px'],
  // Raw layer: read-only true insets. Remaining layer (--inset-*) defaults to
  // raw and is what <SafeArea> zeroes per consumed edge for its subtree.
  ['--ride-raw-inset-top', 'max(env(safe-area-inset-top, 0px), var(--safe-area-top, 0px))'],
  ['--ride-raw-inset-right', 'max(env(safe-area-inset-right, 0px), var(--safe-area-right, 0px))'],
  ['--ride-raw-inset-bottom', 'max(env(safe-area-inset-bottom, 0px), var(--safe-area-bottom, 0px))'],
  ['--ride-raw-inset-left', 'max(env(safe-area-inset-left, 0px), var(--safe-area-left, 0px))'],
  ['--inset-top', 'var(--ride-raw-inset-top)'],
  ['--inset-right', 'var(--ride-raw-inset-right)'],
  ['--inset-bottom', 'var(--ride-raw-inset-bottom)'],
  ['--inset-left', 'var(--ride-raw-inset-left)'],
  ['--keyboard-height', '0px'],
  // Floating top FAB bar geometry (shell chrome): 48px FABs on a 12px pad
  // with 8px gaps; --ride-chrome-top is the full FAB-row height guests pad
  // their first row by (host pushes the measured px value over this default).
  ['--ride-top-fab-size', '48px'],
  ['--ride-top-bar-gap', '8px'],
  ['--ride-top-bar-pad', '12px'],
  ['--ride-chrome-top', 'calc(var(--ride-top-bar-pad) * 2 + var(--ride-top-fab-size))'],
  ['--ride-window-chrome-top', '0px'],
  ['--ride-top-bar-offset', '0px'],
];

const lightMap = Object.fromEntries(LIGHT_VARS);
const darkMap = Object.fromEntries(DARK_VARS);
assertContrast('light.foreground', lightMap['--foreground'], lightMap['--background'], 4.5);
assertContrast('light.muted-foreground', lightMap['--muted-foreground'], lightMap['--glass-pane-card-fallback'], 4.5);
assertContrast('light.md-primary', lightMap['--md-sys-color-on-primary'], lightMap['--md-sys-color-primary'], 4.5);
assertContrast('light.md-secondary-container', lightMap['--md-sys-color-on-secondary-container'], lightMap['--md-sys-color-secondary-container'], 4.5);
assertContrast('light.cobalt-fallback', lightMap['--md-sys-color-on-secondary-container'], lightMap['--glass-pane-cobalt-fallback'], 7.0);
assertContrast('light.md-surface', lightMap['--md-sys-color-on-surface'], lightMap['--md-sys-color-surface'], 4.5);
assertContrast('light.error', lightChecks.onError, lightChecks.error, 4.5);
assertContrast('dark.foreground', darkMap['--foreground'], darkMap['--glass-pane-card-fallback'], 4.5);
assertContrast('dark.muted-foreground', darkMap['--muted-foreground'], darkMap['--glass-pane-card-fallback'], 4.5);
assertContrast('dark.md-primary', darkMap['--md-sys-color-on-primary'], darkMap['--md-sys-color-primary'], 4.5);
assertContrast('dark.md-secondary-container', darkMap['--md-sys-color-on-secondary-container'], darkMap['--md-sys-color-secondary-container'], 4.5);
assertContrast('dark.cobalt-fallback', darkMap['--md-sys-color-on-secondary-container'], darkMap['--glass-pane-cobalt-fallback'], 7.0);
assertContrast('dark.md-surface', darkMap['--md-sys-color-on-surface'], darkMap['--md-sys-color-surface'], 4.5);
assertContrast('dark.error', darkChecks.onError, darkChecks.error, 4.5);

const formatVars = (entries: Array<[string, string]>, indent = '  ') =>
  entries.map(([k, v]) => `${indent}${k}: ${v};`).join('\n');

const css = `/* Auto-generated by @ride/tokens/scripts/generate-tokens.ts (Seed: ${SEED_HEX}) */

:root {
  color-scheme: light;
${formatVars([...STATIC_VARS, ...LIGHT_VARS])}
}

:root.dark,
:root[data-theme="dark"] {
  color-scheme: dark;
${formatVars(DARK_VARS)}
}

@media (prefers-color-scheme: dark) {
  :root[data-theme="system"],
  :root:not([data-theme]) {
    color-scheme: dark;
${formatVars(DARK_VARS, '    ')}
  }
}

:root[data-native-vibrancy="true"]:not([data-fullscreen="true"]) {
${formatVars(VIBRANCY_LIGHT_VARS)}
}

:root[data-native-vibrancy="true"]:not([data-fullscreen="true"]).dark,
:root[data-native-vibrancy="true"]:not([data-fullscreen="true"])[data-theme="dark"] {
${formatVars(VIBRANCY_DARK_VARS)}
}

@media (prefers-color-scheme: dark) {
  :root[data-native-vibrancy="true"]:not([data-fullscreen="true"])[data-theme="system"],
  :root[data-native-vibrancy="true"]:not([data-fullscreen="true"]):not([data-theme]) {
${formatVars(VIBRANCY_DARK_VARS, '    ')}
  }
}

:root[data-glass-tier="mobile-alpha"] {
${formatVars(MOBILE_ALPHA_VARS)}
}

/* Fix root rem scaling: lock html at 100% (16px), apply 14px base on body */
html {
  font-size: 100%;
  -webkit-font-smoothing: antialiased;
  -moz-osx-font-smoothing: grayscale;
}

body {
  margin: 0;
  padding: 0;
  font-family: var(--font-sans);
  font-size: var(--md-sys-typescale-body-medium-size);
  line-height: 1.5;
  letter-spacing: 0;
  text-spacing-trim: normal;
  text-autospace: normal;
  line-break: strict;
  color: var(--foreground);
  background-color: var(--background);
  font-variant-numeric: tabular-nums;
}

.tabular-nums {
  font-variant-numeric: tabular-nums;
}
`;

const srcDir = path.resolve(import.meta.dirname, '../src');
const tokensPath = path.join(srcDir, 'tokens.css');
if (process.argv.includes('--check')) {
  const existing = fs.existsSync(tokensPath) ? fs.readFileSync(tokensPath, 'utf8') : null;
  if (existing !== css) {
    console.error(
      `tokens.css is out of date with scripts/generate-tokens.ts. Run: pnpm --dir crates/ride-tauri/ui --filter @ride/tokens generate`,
    );
    process.exit(1);
  }
  console.log(`tokens.css ok (${LIGHT_VARS.length} themed, ${STATIC_VARS.length} static vars).`);
} else {
  fs.mkdirSync(srcDir, { recursive: true });
  fs.writeFileSync(tokensPath, css, 'utf8');
  console.log(`Generated ${path.relative(process.cwd(), tokensPath)} (${LIGHT_VARS.length} themed, ${STATIC_VARS.length} static vars).`);
}
