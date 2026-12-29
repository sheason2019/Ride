//! Semantic theme resolution (`SurfaceTheme` -> `Color` / `MarkdownTheme`)
//! and light/dark terminal brightness detection.

use std::io::IsTerminal;
use std::time::Duration;

use ratatui::style::Color;
use terminal_colorsaurus::{QueryOptions, background_color};

use super::render_card::resolve_rgb;
use super::style::{SurfaceTone, Tone};

const OSC11_TIMEOUT: Duration = Duration::from_millis(180);

pub const BG: Color = Color::Reset;
pub const BORDER_FG: Color = Color::Rgb(70, 70, 78);
pub const TEXT_FG: Color = Color::Rgb(254, 254, 254);
pub const MUTED_FG: Color = Color::Rgb(120, 120, 128);
pub const THINKING_FG: Color = Color::Rgb(128, 128, 128);
pub const ERROR_FG: Color = Color::Rgb(200, 100, 100);
pub const RIDE_ORANGE: Color = Color::Rgb(0xf9, 0x73, 0x16);
pub const LINK_FG: Color = Color::Rgb(88, 156, 214);
pub const CODE_FG: Color = Color::Rgb(120, 200, 120);
pub const CODE_BLOCK_FG: Color = Color::Rgb(205, 205, 215);
pub const CODE_BLOCK_BG: Color = Color::Rgb(18, 18, 18);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeBrightness {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyntaxPalette {
    pub keyword: Color,
    pub string: Color,
    pub comment: Color,
    pub number: Color,
    pub type_name: Color,
    pub function: Color,
    pub punctuation: Color,
}

impl SyntaxPalette {
    pub const DARK_NORMAL: Self = Self {
        keyword: Color::Rgb(198, 134, 232),
        string: Color::Rgb(126, 206, 138),
        comment: Color::Rgb(118, 128, 146),
        number: Color::Rgb(230, 174, 102),
        type_name: Color::Rgb(112, 196, 218),
        function: Color::Rgb(116, 174, 240),
        punctuation: Color::Rgb(152, 162, 178),
    };

    pub const LIGHT_NORMAL: Self = Self {
        keyword: Color::Rgb(136, 46, 178),
        string: Color::Rgb(22, 122, 56),
        comment: Color::Rgb(106, 115, 128),
        number: Color::Rgb(168, 86, 16),
        type_name: Color::Rgb(14, 114, 142),
        function: Color::Rgb(34, 96, 184),
        punctuation: Color::Rgb(92, 102, 118),
    };
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct MarkdownTheme {
    pub bg: Color,
    pub text_fg: Color,
    pub heading_fg: Color,
    pub marker_fg: Color,
    pub inline_code_fg: Color,
    pub inline_code_bg: Color,
    pub code_block_fg: Color,
    pub code_block_bg: Color,
    pub link_fg: Color,
    pub quote_fg: Color,
    pub border: Color,
    pub syntax: SyntaxPalette,
}

pub const MD_NORMAL: MarkdownTheme = MarkdownTheme {
    bg: BG,
    text_fg: TEXT_FG,
    heading_fg: RIDE_ORANGE,
    marker_fg: RIDE_ORANGE,
    inline_code_fg: CODE_FG,
    inline_code_bg: Color::Reset,
    code_block_fg: CODE_BLOCK_FG,
    code_block_bg: CODE_BLOCK_BG,
    link_fg: LINK_FG,
    quote_fg: THINKING_FG,
    border: BORDER_FG,
    syntax: SyntaxPalette::DARK_NORMAL,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceTheme {
    pub brightness: ThemeBrightness,
    pub canvas_bg_rgb: (u8, u8, u8),
    pub canvas_forced: bool,
    pub card_bg: Color,
    pub card_header_bg: Color,
    pub row_focus_bg: Color,
    pub modal_bg: Color,
    pub input_bg: Color,
    pub chip_bg: Color,
    pub cta_bg: Color,
    pub cta_fg: Color,
    pub code_bg: Color,
    pub code_fg: Color,
    pub inline_code_fg: Color,
    pub link_fg: Color,
    pub border: Color,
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
        let panel = if avg >= 252 {
            lerp_tuple(canvas_bg_rgb, (244, 246, 250), 0.55)
        } else {
            lerp_tuple(canvas_bg_rgb, (255, 255, 255), 0.78)
        };
        let input = lerp_tuple(panel, (222, 230, 242), 0.62);
        let code = lerp_tuple(panel, (232, 238, 246), 0.55);
        let row_focus = lerp_tuple(panel, (245, 224, 198), 0.42);
        let chip = lerp_tuple(panel, (216, 224, 236), 0.42);
        let shadow_tint = derive_light_shadow(canvas_bg_rgb);
        let scrim_target = lerp_tuple(canvas_bg_rgb, (196, 205, 220), 0.72);
        Self {
            brightness: ThemeBrightness::Light,
            canvas_bg_rgb,
            canvas_forced: false,
            card_bg: rgb(panel),
            card_header_bg: rgb(panel),
            row_focus_bg: rgb(row_focus),
            modal_bg: rgb(panel),
            input_bg: rgb(input),
            chip_bg: rgb(chip),
            cta_bg: Color::Rgb(176, 86, 20),
            cta_fg: Color::Rgb(255, 255, 255),
            code_bg: rgb(code),
            code_fg: Color::Rgb(36, 41, 47),
            inline_code_fg: Color::Rgb(22, 126, 56),
            link_fg: Color::Rgb(34, 102, 184),
            border: Color::Rgb(156, 168, 188),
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
        let panel = (
            canvas_bg_rgb.0.saturating_add(10).max(24),
            canvas_bg_rgb.1.saturating_add(12).max(27),
            canvas_bg_rgb.2.saturating_add(16).max(34),
        );
        let input = (
            canvas_bg_rgb.0.saturating_sub(2).max(12),
            canvas_bg_rgb.1.saturating_sub(2).max(14),
            canvas_bg_rgb.2.saturating_sub(3).max(18),
        );
        let chip = (
            panel.0.saturating_add(10),
            panel.1.saturating_add(12),
            panel.2.saturating_add(16),
        );
        let row_focus = lerp_tuple(
            (
                panel.0.saturating_add(14),
                panel.1.saturating_add(14),
                panel.2.saturating_add(14),
            ),
            (128, 94, 56),
            0.26,
        );
        Self {
            brightness: ThemeBrightness::Dark,
            canvas_bg_rgb,
            canvas_forced: false,
            card_bg: rgb(panel),
            card_header_bg: rgb(panel),
            row_focus_bg: rgb(row_focus),
            modal_bg: rgb(panel),
            input_bg: rgb(input),
            chip_bg: rgb(chip),
            cta_bg: Color::Rgb(196, 138, 68),
            cta_fg: Color::Rgb(18, 20, 26),
            code_bg: rgb(input),
            code_fg: Color::Rgb(205, 212, 224),
            inline_code_fg: CODE_FG,
            link_fg: LINK_FG,
            border: Color::Rgb(74, 80, 96),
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

    pub fn canvas_bg(&self) -> Color {
        if self.canvas_forced {
            rgb(self.canvas_bg_rgb)
        } else {
            Color::Reset
        }
    }

    pub fn shadow_color(&self) -> Color {
        let alpha = match self.brightness {
            ThemeBrightness::Light => 0.42_f32,
            ThemeBrightness::Dark => 0.50_f32,
        };
        rgb(lerp_tuple(self.canvas_bg_rgb, self.shadow_tint, alpha))
    }

    pub fn resolve_fg(&self, tone: Tone) -> Color {
        match tone {
            Tone::Default | Tone::Assistant => self.fg_primary,
            Tone::Muted => self.fg_muted,
            Tone::Secondary => self.fg_secondary,
            Tone::Accent | Tone::User => self.accent,
            Tone::Success => self.status_ok,
            Tone::Warning => self.status_warn,
            Tone::Error => self.status_err,
            Tone::Inverse => self.cta_fg,
        }
    }

    /// Foreground-first same-hue hover modulation (keeps resting background untouched).
    /// Brightens mid-tones and softens ceiling/floor primary text along its own hue.
    pub fn resolve_fg_hover(&self, tone: Tone, hovered: bool) -> Color {
        if !hovered {
            return self.resolve_fg(tone);
        }
        match (self.brightness, tone) {
            (ThemeBrightness::Dark, Tone::Default | Tone::Assistant) => Color::Rgb(172, 182, 200),
            (ThemeBrightness::Dark, Tone::Secondary) => Color::Rgb(246, 249, 255),
            (ThemeBrightness::Dark, Tone::Muted) => Color::Rgb(210, 218, 232),
            (ThemeBrightness::Dark, Tone::Accent | Tone::User) => Color::Rgb(255, 210, 142),
            (ThemeBrightness::Dark, Tone::Error) => Color::Rgb(255, 162, 162),
            (ThemeBrightness::Dark, Tone::Success) => Color::Rgb(160, 244, 192),
            (ThemeBrightness::Dark, Tone::Warning) => Color::Rgb(255, 216, 138),
            (ThemeBrightness::Light, Tone::Default | Tone::Assistant) => Color::Rgb(92, 102, 120),
            (ThemeBrightness::Light, Tone::Secondary) => Color::Rgb(14, 16, 22),
            (ThemeBrightness::Light, Tone::Muted) => Color::Rgb(36, 42, 54),
            (ThemeBrightness::Light, Tone::Accent | Tone::User) => Color::Rgb(228, 120, 32),
            (ThemeBrightness::Light, Tone::Error) => Color::Rgb(136, 16, 16),
            (ThemeBrightness::Light, Tone::Success) => Color::Rgb(10, 94, 42),
            (ThemeBrightness::Light, Tone::Warning) => Color::Rgb(136, 70, 6),
            (_, Tone::Inverse) => self.cta_fg,
        }
    }

    pub fn hover_bg_for(&self, base: Color) -> Color {
        match self.brightness {
            ThemeBrightness::Dark => {
                if base == self.cta_bg {
                    Color::Rgb(220, 162, 92)
                } else if base == self.row_focus_bg {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (232, 186, 128),
                        0.18,
                    ))
                } else if base == self.chip_bg {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (124, 140, 172),
                        0.30,
                    ))
                } else if base == self.input_bg {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (108, 122, 152),
                        0.28,
                    ))
                } else if base == Color::Reset || base == self.canvas_bg() {
                    rgb(lerp_tuple(self.canvas_bg_rgb, (112, 126, 156), 0.26))
                } else {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (124, 138, 168),
                        0.24,
                    ))
                }
            }
            ThemeBrightness::Light => {
                if base == self.cta_bg {
                    Color::Rgb(202, 104, 28)
                } else if base == self.row_focus_bg {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (224, 186, 138),
                        0.45,
                    ))
                } else if base == self.chip_bg {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (184, 198, 222),
                        0.50,
                    ))
                } else if base == self.input_bg {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (192, 206, 228),
                        0.46,
                    ))
                } else if base == Color::Reset || base == self.canvas_bg() {
                    rgb(lerp_tuple(self.canvas_bg_rgb, (186, 200, 222), 0.52))
                } else {
                    rgb(lerp_tuple(
                        resolve_rgb(base, self.canvas_bg_rgb),
                        (194, 208, 230),
                        0.52,
                    ))
                }
            }
        }
    }

    pub fn resolve_bg(&self, surface: SurfaceTone) -> Option<Color> {
        match surface {
            SurfaceTone::Transparent => None,
            SurfaceTone::Canvas => Some(self.canvas_bg()),
            SurfaceTone::Elevated => Some(self.card_bg),
            SurfaceTone::Header => Some(self.card_header_bg),
            SurfaceTone::RowFocus => Some(self.row_focus_bg),
            SurfaceTone::Input => Some(self.input_bg),
            SurfaceTone::Chip => Some(self.chip_bg),
            SurfaceTone::Cta => Some(self.cta_bg),
            SurfaceTone::Code => Some(self.code_bg),
            SurfaceTone::Modal => Some(self.modal_bg),
        }
    }

    pub fn markdown_theme(&self, surface_bg: Option<Color>, dimmed: bool) -> MarkdownTheme {
        let bg = surface_bg.unwrap_or_else(|| self.canvas_bg());
        MarkdownTheme {
            bg,
            text_fg: if dimmed {
                self.fg_muted
            } else {
                self.fg_primary
            },
            heading_fg: self.accent,
            marker_fg: if dimmed {
                self.fg_secondary
            } else {
                self.accent
            },
            inline_code_fg: self.inline_code_fg,
            inline_code_bg: self.code_bg,
            code_block_fg: if dimmed { self.fg_muted } else { self.code_fg },
            code_block_bg: self.code_bg,
            link_fg: self.link_fg,
            quote_fg: self.fg_muted,
            border: self.border,
            syntax: if self.brightness == ThemeBrightness::Light {
                SyntaxPalette::LIGHT_NORMAL
            } else {
                SyntaxPalette::DARK_NORMAL
            },
        }
    }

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

    pub fn from_env() -> Self {
        let env_theme = std::env::var("RIDE_THEME").ok();
        let colorfgbg = std::env::var("COLORFGBG").ok();
        resolve_detect(env_theme.as_deref(), None, colorfgbg.as_deref())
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

        let forced = resolve_detect(Some("light"), Some((40, 44, 52)), Some("15;0"));
        assert_eq!(forced.brightness, ThemeBrightness::Light);
        assert!(forced.canvas_forced);
        assert_eq!(forced.canvas_bg(), Color::Rgb(242, 244, 248));

        let ghostty = resolve_detect(None, Some((40, 44, 52)), Some("0;15"));
        assert_eq!(ghostty.brightness, ThemeBrightness::Dark);
        assert!(!ghostty.canvas_forced);
        assert_eq!(ghostty.canvas_bg(), Color::Reset);

        let fallback = resolve_detect(None, None, None);
        assert_eq!(fallback.brightness, ThemeBrightness::Dark);
        assert!(!fallback.canvas_forced);
    }

    #[test]
    fn semantic_contrast_and_markdown_theme_hold_for_dark_and_light() {
        for (surface, bg_rgb) in [
            (SurfaceTheme::dark(None), (16, 18, 24)),
            (SurfaceTheme::light(None), (242, 244, 248)),
        ] {
            let md = surface.markdown_theme(None, false);
            assert_ne!(md.inline_code_fg, md.text_fg);
            assert_ne!(md.heading_fg, md.text_fg);
            assert_ne!(md.link_fg, md.text_fg);
            let inline_fg = rgb_tuple(md.inline_code_fg);
            let code_bg = rgb_tuple(md.code_block_bg);
            assert!(contrast_ratio(inline_fg, code_bg) >= 4.5);
            assert!(contrast_ratio(inline_fg, bg_rgb) >= 4.5);
            assert!(contrast_ratio(rgb_tuple(md.border), bg_rgb) >= 1.8);
            assert!(contrast_ratio(rgb_tuple(md.syntax.keyword), code_bg) >= 4.5);
            assert!(contrast_ratio(rgb_tuple(md.syntax.string), code_bg) >= 4.5);
        }
    }

    #[test]
    fn hover_palette_distinguishes_every_surface_and_lifts_muted_fg() {
        for surface in [SurfaceTheme::dark(None), SurfaceTheme::light(None)] {
            for base in [
                surface.card_bg,
                surface.card_header_bg,
                surface.modal_bg,
                surface.row_focus_bg,
                surface.chip_bg,
                surface.input_bg,
                surface.cta_bg,
                surface.canvas_bg(),
                Color::Reset,
            ] {
                assert_ne!(
                    surface.hover_bg_for(base),
                    base,
                    "hover color matched base {base:?} for {:?}",
                    surface.brightness
                );
            }
            for tone in [
                Tone::Default,
                Tone::Assistant,
                Tone::Secondary,
                Tone::Muted,
                Tone::Accent,
                Tone::User,
                Tone::Success,
                Tone::Warning,
                Tone::Error,
            ] {
                let base = rgb_tuple(surface.resolve_fg(tone));
                let hov = rgb_tuple(surface.resolve_fg_hover(tone, true));
                assert_ne!(hov, base, "hover fg matched base for {tone:?}");
                let max_delta = base
                    .0
                    .abs_diff(hov.0)
                    .max(base.1.abs_diff(hov.1))
                    .max(base.2.abs_diff(hov.2));
                assert!(
                    max_delta >= 30,
                    "hover fg delta {max_delta} too small for {tone:?} in {:?}",
                    surface.brightness
                );
                assert_eq!(
                    surface.resolve_fg_hover(tone, false),
                    surface.resolve_fg(tone)
                );
            }
            assert_eq!(
                surface.resolve_fg_hover(Tone::Inverse, true),
                surface.cta_fg
            );
        }
    }
}
