//! Light/Dark terminal detection and adaptive Stained-Glass [`SurfaceTheme`] RGB ladders.

use std::io::IsTerminal;
use std::time::Duration;

use ratatui::style::Color;
use ride_tui_sdk::types::{ThemePalette, encode_color};
use terminal_colorsaurus::{QueryOptions, background_color};

const OSC11_TIMEOUT: Duration = Duration::from_millis(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeBrightness {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceTheme {
    pub brightness: ThemeBrightness,
    pub canvas_bg_rgb: (u8, u8, u8),
    /// When `true` (explicit `RIDE_THEME`), fill the outer canvas with `canvas_bg_rgb`
    /// instead of `Color::Reset` so forced theme previews stay visually coherent.
    pub canvas_forced: bool,
    pub card_bg: Color,
    pub card_header_bg: Color,
    pub row_focus_bg: Color,
    pub modal_bg: Color,
    pub input_bg: Color,
    pub chip_bg: Color,
    pub cta_bg: Color,
    pub cta_fg: Color,
    pub fg_primary: Color,
    pub fg_secondary: Color,
    pub fg_muted: Color,
    pub accent: Color,
    pub status_ok: Color,
    pub status_warn: Color,
    pub status_err: Color,
    pub shadow_tint: (u8, u8, u8),
    pub scrim_target: (u8, u8, u8),
    pub scrim_alpha: f32,
}

impl Default for SurfaceTheme {
    fn default() -> Self {
        Self::dark(None)
    }
}

impl SurfaceTheme {
    pub fn light(term_bg: Option<(u8, u8, u8)>) -> Self {
        let canvas_bg_rgb = term_bg.unwrap_or((242, 244, 248));
        let avg = (canvas_bg_rgb.0 as u16 + canvas_bg_rgb.1 as u16 + canvas_bg_rgb.2 as u16) / 3;
        let card = if avg >= 252 {
            lerp_tuple(canvas_bg_rgb, (246, 248, 252), 0.45)
        } else {
            lerp_tuple(canvas_bg_rgb, (255, 255, 255), 0.70)
        };
        let card_header = lerp_tuple(card, (226, 232, 242), 0.48);
        let modal = lerp_tuple(canvas_bg_rgb, (255, 255, 255), 0.90);
        let input = lerp_tuple(modal, (234, 239, 247), 0.55);
        let row_focus = lerp_tuple(card, (245, 224, 198), 0.40);
        let chip = lerp_tuple(card_header, (216, 224, 236), 0.35);
        let shadow_tint = derive_light_shadow(canvas_bg_rgb);
        let scrim_target = lerp_tuple(canvas_bg_rgb, (196, 205, 220), 0.72);
        Self {
            brightness: ThemeBrightness::Light,
            canvas_bg_rgb,
            canvas_forced: false,
            card_bg: rgb(card),
            card_header_bg: rgb(card_header),
            row_focus_bg: rgb(row_focus),
            modal_bg: rgb(modal),
            input_bg: rgb(input),
            chip_bg: rgb(chip),
            cta_bg: Color::Rgb(176, 86, 20),
            cta_fg: Color::Rgb(255, 255, 255),
            fg_primary: Color::Rgb(24, 27, 34),
            fg_secondary: Color::Rgb(74, 82, 96),
            fg_muted: Color::Rgb(102, 110, 126),
            accent: Color::Rgb(176, 86, 20),
            status_ok: Color::Rgb(22, 148, 72),
            status_warn: Color::Rgb(196, 112, 14),
            status_err: Color::Rgb(204, 44, 44),
            shadow_tint,
            scrim_target,
            scrim_alpha: 0.52,
        }
    }

    pub fn dark(term_bg: Option<(u8, u8, u8)>) -> Self {
        let canvas_bg_rgb = term_bg.unwrap_or((16, 18, 24));
        let card = (
            canvas_bg_rgb.0.saturating_add(8).max(22),
            canvas_bg_rgb.1.saturating_add(10).max(25),
            canvas_bg_rgb.2.saturating_add(14).max(32),
        );
        let card_header = (
            card.0.saturating_add(4),
            card.1.saturating_add(6),
            card.2.saturating_add(11),
        );
        let modal = (
            card.0.saturating_add(7),
            card.1.saturating_add(8),
            card.2.saturating_add(11),
        );
        let input = (
            canvas_bg_rgb.0.saturating_add(4).max(18),
            canvas_bg_rgb.1.saturating_add(5).max(20),
            canvas_bg_rgb.2.saturating_add(7).max(26),
        );
        let chip = (
            card_header.0.saturating_add(8),
            card_header.1.saturating_add(9),
            card_header.2.saturating_add(12),
        );
        let row_focus = lerp_tuple(
            (
                card.0.saturating_add(14),
                card.1.saturating_add(14),
                card.2.saturating_add(14),
            ),
            (128, 94, 56),
            0.26,
        );
        Self {
            brightness: ThemeBrightness::Dark,
            canvas_bg_rgb,
            canvas_forced: false,
            card_bg: rgb(card),
            card_header_bg: rgb(card_header),
            row_focus_bg: rgb(row_focus),
            modal_bg: rgb(modal),
            input_bg: rgb(input),
            chip_bg: rgb(chip),
            cta_bg: Color::Rgb(196, 138, 68),
            cta_fg: Color::Rgb(18, 20, 26),
            fg_primary: Color::Rgb(232, 236, 244),
            fg_secondary: Color::Rgb(176, 184, 198),
            fg_muted: Color::Rgb(144, 153, 170),
            accent: Color::Rgb(218, 165, 96),
            status_ok: Color::Rgb(106, 196, 144),
            status_warn: Color::Rgb(224, 176, 86),
            status_err: Color::Rgb(224, 114, 114),
            shadow_tint: (0, 0, 0),
            scrim_target: (6, 7, 10),
            scrim_alpha: 0.60,
        }
    }

    pub fn from_brightness(brightness: ThemeBrightness, term_bg: Option<(u8, u8, u8)>) -> Self {
        match brightness {
            ThemeBrightness::Light => Self::light(term_bg),
            ThemeBrightness::Dark => Self::dark(term_bg),
        }
    }

    pub fn with_forced_canvas(mut self, forced: bool) -> Self {
        self.canvas_forced = forced;
        self
    }

    /// Returns `Color::Reset` when blending seamlessly over the terminal's native canvas,
    /// or `Color::Rgb(canvas_bg_rgb)` when `RIDE_THEME` explicitly overrides terminal polarity.
    pub fn canvas_bg(&self) -> Color {
        if self.canvas_forced {
            rgb(self.canvas_bg_rgb)
        } else {
            Color::Reset
        }
    }

    /// Detects terminal brightness and background RGB before entering raw mode /
    /// alternate screen: `RIDE_THEME` (explicit override) -> OSC 11 -> `COLORFGBG` -> `Dark`.
    pub fn detect() -> Self {
        let env_theme = std::env::var("RIDE_THEME").ok();
        if let Some(explicit) = env_theme.as_deref().and_then(parse_theme_pref) {
            return Self::from_brightness(explicit, None).with_forced_canvas(true);
        }

        let term_env = std::env::var("TERM").ok();
        let can_probe = std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && term_env.as_deref() != Some("dumb");
        let osc11_bg = if can_probe {
            let mut opts = QueryOptions::default();
            opts.timeout = OSC11_TIMEOUT;
            background_color(opts).ok().map(|c| c.scale_to_8bit())
        } else {
            None
        };

        let colorfgbg = std::env::var("COLORFGBG").ok();
        resolve_detect(env_theme.as_deref(), osc11_bg, colorfgbg.as_deref())
    }

    /// Deterministic environment-only theme resolution for `TuiAppHost::new` / tests.
    pub fn from_env() -> Self {
        let env_theme = std::env::var("RIDE_THEME").ok();
        let colorfgbg = std::env::var("COLORFGBG").ok();
        resolve_detect(env_theme.as_deref(), None, colorfgbg.as_deref())
    }

    pub fn to_wit_palette(&self) -> ThemePalette {
        ThemePalette {
            bg: encode_color(self.canvas_bg()),
            fg: encode_color(self.fg_primary),
            muted: encode_color(self.fg_muted),
            accent: encode_color(self.accent),
            error: encode_color(self.status_err),
            warning: encode_color(self.status_warn),
            success: encode_color(self.status_ok),
            user_fg: encode_color(self.accent),
            assistant_fg: encode_color(self.fg_primary),
            border: encode_color(self.chip_bg),
            surface_elevated: encode_color(self.card_bg),
            card_header_bg: encode_color(self.card_header_bg),
            row_focus_bg: encode_color(self.row_focus_bg),
            input_bg: encode_color(self.input_bg),
            chip_bg: encode_color(self.chip_bg),
            cta_bg: encode_color(self.cta_bg),
            cta_fg: encode_color(self.cta_fg),
            fg_secondary: encode_color(self.fg_secondary),
            code_bg: encode_color(self.input_bg),
            code_fg: encode_color(self.fg_secondary),
            is_light: self.brightness == ThemeBrightness::Light,
        }
    }
}

pub fn resolve_detect(
    env_theme: Option<&str>,
    osc11_bg: Option<(u8, u8, u8)>,
    colorfgbg: Option<&str>,
) -> SurfaceTheme {
    if let Some(explicit) = env_theme.and_then(parse_theme_pref) {
        return SurfaceTheme::from_brightness(explicit, None).with_forced_canvas(true);
    }
    if let Some(bg) = osc11_bg {
        let brightness = if is_light_rgb(bg) {
            ThemeBrightness::Light
        } else {
            ThemeBrightness::Dark
        };
        return SurfaceTheme::from_brightness(brightness, Some(bg));
    }
    if let Some(brightness) = colorfgbg.and_then(parse_colorfgbg) {
        return SurfaceTheme::from_brightness(brightness, None);
    }
    SurfaceTheme::dark(None)
}

pub fn parse_theme_pref(raw: &str) -> Option<ThemeBrightness> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => Some(ThemeBrightness::Light),
        "dark" => Some(ThemeBrightness::Dark),
        _ => None,
    }
}

pub fn parse_colorfgbg(raw: &str) -> Option<ThemeBrightness> {
    let bg_code: u8 = raw
        .split(';')
        .rfind(|seg| !seg.trim().is_empty())?
        .trim()
        .parse()
        .ok()?;
    if bg_code == 7 || (9..=15).contains(&bg_code) {
        Some(ThemeBrightness::Light)
    } else {
        Some(ThemeBrightness::Dark)
    }
}

#[inline]
pub fn is_light_rgb((r, g, b): (u8, u8, u8)) -> bool {
    let luma = 0.2126 * (r as f32) + 0.7152 * (g as f32) + 0.0722 * (b as f32);
    luma > 127.5
}

#[inline]
fn rgb((r, g, b): (u8, u8, u8)) -> Color {
    Color::Rgb(r, g, b)
}

pub(crate) fn lerp_tuple(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    (
        (a.0 as f32 * inv + b.0 as f32 * t).round() as u8,
        (a.1 as f32 * inv + b.1 as f32 * t).round() as u8,
        (a.2 as f32 * inv + b.2 as f32 * t).round() as u8,
    )
}

fn derive_light_shadow(bg: (u8, u8, u8)) -> (u8, u8, u8) {
    let tinted = lerp_tuple(bg, (158, 170, 190), 0.62);
    (
        tinted.0.min((bg.0 as f32 * 0.82).round() as u8),
        tinted.1.min((bg.1 as f32 * 0.82).round() as u8),
        tinted.2.min((bg.2 as f32 * 0.84).round() as u8),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb_tuple(c: Color) -> (u8, u8, u8) {
        match c {
            Color::Rgb(r, g, b) => (r, g, b),
            other => panic!("expected Color::Rgb, got {other:?}"),
        }
    }

    fn rel_luminance((r, g, b): (u8, u8, u8)) -> f32 {
        fn lin(v: u8) -> f32 {
            let s = v as f32 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
    }

    fn contrast_ratio(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
        let la = rel_luminance(a);
        let lb = rel_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn detection_precedence_honors_env_then_osc11_then_colorfgbg_then_dark() {
        assert_eq!(parse_theme_pref("light"), Some(ThemeBrightness::Light));
        assert_eq!(parse_theme_pref(" DARK "), Some(ThemeBrightness::Dark));
        assert_eq!(parse_theme_pref("system"), None);
        assert_eq!(parse_colorfgbg("0;15"), Some(ThemeBrightness::Light));
        assert_eq!(parse_colorfgbg("15;0"), Some(ThemeBrightness::Dark));

        // 1. Explicit RIDE_THEME overrides OSC 11 and forces opaque canvas.
        let forced = resolve_detect(Some("light"), Some((40, 44, 52)), Some("15;0"));
        assert_eq!(forced.brightness, ThemeBrightness::Light);
        assert!(forced.canvas_forced);
        assert_eq!(forced.canvas_bg(), Color::Rgb(242, 244, 248));

        // 2. OSC 11 Ghostty dark (#282C34) wins over COLORFGBG light hint and uses Color::Reset.
        let ghostty = resolve_detect(None, Some((40, 44, 52)), Some("0;15"));
        assert_eq!(ghostty.brightness, ThemeBrightness::Dark);
        assert!(!ghostty.canvas_forced);
        assert_eq!(ghostty.canvas_bg(), Color::Reset);
        assert_eq!(ghostty.canvas_bg_rgb, (40, 44, 52));

        // 3. OSC 11 pure white (#FFFFFF) selects Light and keeps Color::Reset.
        let light_osc = resolve_detect(None, Some((255, 255, 255)), Some("15;0"));
        assert_eq!(light_osc.brightness, ThemeBrightness::Light);
        assert!(!light_osc.canvas_forced);
        assert_eq!(light_osc.canvas_bg(), Color::Reset);
        assert_eq!(light_osc.canvas_bg_rgb, (255, 255, 255));

        // 4. Invalid RIDE_THEME ("system") falls through to OSC 11, then COLORFGBG, then Dark.
        let via_cfgbg = resolve_detect(Some("system"), None, Some("0;15"));
        assert_eq!(via_cfgbg.brightness, ThemeBrightness::Light);
        assert!(!via_cfgbg.canvas_forced);

        let fallback = resolve_detect(None, None, None);
        assert_eq!(fallback.brightness, ThemeBrightness::Dark);
        assert!(!fallback.canvas_forced);
        assert_eq!(fallback.canvas_bg(), Color::Reset);
    }

    #[test]
    fn adaptive_surface_and_shadow_derivation_across_dark_and_light_terminals() {
        for bg in [(40, 44, 52), (22, 24, 31)] {
            let dark = SurfaceTheme::dark(Some(bg));
            let card = rgb_tuple(dark.card_bg);
            let header = rgb_tuple(dark.card_header_bg);
            let modal = rgb_tuple(dark.modal_bg);
            let focus = rgb_tuple(dark.row_focus_bg);
            assert!(rel_luminance(card) > rel_luminance(bg));
            assert!(rel_luminance(header) > rel_luminance(bg));
            assert!(rel_luminance(modal) > rel_luminance(card));
            assert!(rel_luminance(focus) > rel_luminance(card));
            assert_eq!(dark.shadow_tint, (0, 0, 0));

            let inner_shadow = lerp_tuple(bg, dark.shadow_tint, 0.55);
            let outer_shadow = lerp_tuple(bg, dark.shadow_tint, 0.28);
            assert!(rel_luminance(inner_shadow) < rel_luminance(outer_shadow));
            assert!(rel_luminance(outer_shadow) < rel_luminance(bg));

            assert!(contrast_ratio(rgb_tuple(dark.fg_muted), bg) >= 4.5);
            assert!(contrast_ratio(rgb_tuple(dark.fg_primary), card) >= 7.0);
            assert!(contrast_ratio(rgb_tuple(dark.cta_fg), rgb_tuple(dark.cta_bg)) >= 4.5);
        }

        for bg in [(255, 255, 255), (242, 244, 248)] {
            let light = SurfaceTheme::light(Some(bg));
            let card = rgb_tuple(light.card_bg);
            let header = rgb_tuple(light.card_header_bg);
            assert!(light.shadow_tint.0 < bg.0 && light.shadow_tint.1 < bg.1);
            assert!(light.scrim_target.0 > 180 && light.scrim_target.2 > 180);
            assert_ne!(card, header);
            assert!(contrast_ratio(rgb_tuple(light.fg_muted), bg) >= 4.5);
            assert!(contrast_ratio(rgb_tuple(light.fg_primary), card) >= 7.0);
            assert!(contrast_ratio(rgb_tuple(light.cta_fg), rgb_tuple(light.cta_bg)) >= 4.5);
        }
    }
}
