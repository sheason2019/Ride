//! Light/Dark terminal detection and Stained-Glass [`SurfaceTheme`] RGB ladders.

use std::io::IsTerminal;
use std::path::Path;
use std::time::Duration;

use ratatui::style::Color;
use ride_tui_sdk::types::{ThemePalette, encode_color};
use terminal_colorsaurus::{QueryOptions, background_color};

const OSC11_TIMEOUT: Duration = Duration::from_millis(80);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeBrightness {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceTheme {
    pub brightness: ThemeBrightness,
    pub canvas_bg_rgb: (u8, u8, u8),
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
        let canvas_bg_rgb = term_bg.unwrap_or((243, 245, 248));
        let shadow_tint = match term_bg {
            Some(bg) => derive_light_shadow(bg),
            None => (198, 206, 218),
        };
        let scrim_target = match term_bg {
            Some(bg) => lerp_tuple(bg, (196, 204, 218), 0.65),
            None => (207, 214, 226),
        };
        Self {
            brightness: ThemeBrightness::Light,
            canvas_bg_rgb,
            card_bg: Color::Rgb(250, 251, 253),
            card_header_bg: Color::Rgb(238, 242, 248),
            row_focus_bg: Color::Rgb(255, 244, 235),
            modal_bg: Color::Rgb(255, 255, 255),
            input_bg: Color::Rgb(243, 245, 249),
            chip_bg: Color::Rgb(235, 239, 246),
            cta_bg: Color::Rgb(249, 115, 22),
            cta_fg: Color::Rgb(255, 255, 255),
            fg_primary: Color::Rgb(24, 24, 27),
            fg_secondary: Color::Rgb(82, 82, 91),
            fg_muted: Color::Rgb(113, 113, 122),
            accent: Color::Rgb(234, 88, 12),
            status_ok: Color::Rgb(22, 163, 74),
            status_warn: Color::Rgb(217, 119, 6),
            status_err: Color::Rgb(220, 38, 38),
            shadow_tint,
            scrim_target,
            scrim_alpha: 0.52,
        }
    }

    pub fn dark(term_bg: Option<(u8, u8, u8)>) -> Self {
        let canvas_bg_rgb = term_bg.unwrap_or((16, 18, 24));
        let shadow_tint = match term_bg {
            Some(bg) => (
                (bg.0 as f32 * 0.35).round() as u8,
                (bg.1 as f32 * 0.35).round() as u8,
                ((bg.2 as f32 * 0.38).round() as u8).max(4),
            ),
            None => (6, 7, 11),
        };
        Self {
            brightness: ThemeBrightness::Dark,
            canvas_bg_rgb,
            card_bg: Color::Rgb(24, 28, 36),
            card_header_bg: Color::Rgb(27, 32, 43),
            row_focus_bg: Color::Rgb(44, 32, 26),
            modal_bg: Color::Rgb(31, 36, 48),
            input_bg: Color::Rgb(22, 25, 34),
            chip_bg: Color::Rgb(38, 44, 58),
            cta_bg: Color::Rgb(249, 115, 22),
            cta_fg: Color::Rgb(255, 255, 255),
            fg_primary: Color::Rgb(244, 244, 245),
            fg_secondary: Color::Rgb(161, 161, 170),
            fg_muted: Color::Rgb(113, 113, 122),
            accent: Color::Rgb(249, 115, 22),
            status_ok: Color::Rgb(74, 222, 128),
            status_warn: Color::Rgb(251, 191, 36),
            status_err: Color::Rgb(248, 113, 113),
            shadow_tint,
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

    /// Detects terminal brightness and background RGB before entering raw mode /
    /// alternate screen: `RIDE_THEME` -> `<home>/gui-theme` -> OSC 11 -> fallback.
    pub fn detect(ride_home: Option<&Path>) -> Self {
        let env_theme = std::env::var("RIDE_THEME").ok();
        let file_theme =
            ride_home.and_then(|root| std::fs::read_to_string(root.join("gui-theme")).ok());
        if let Some(explicit) =
            resolve_explicit_override(env_theme.as_deref(), file_theme.as_deref())
        {
            return Self::from_brightness(explicit, None);
        }

        let term_env = std::env::var("TERM").ok();
        let can_probe = std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && term_env.as_deref() != Some("dumb");
        if can_probe {
            let mut opts = QueryOptions::default();
            opts.timeout = OSC11_TIMEOUT;
            if let Ok(bg) = background_color(opts) {
                let brightness = if bg.perceived_lightness() > 0.5 {
                    ThemeBrightness::Light
                } else {
                    ThemeBrightness::Dark
                };
                return Self::from_brightness(brightness, Some(bg.scale_to_8bit()));
            }
        }

        let colorfgbg = std::env::var("COLORFGBG").ok();
        let fallback = fallback_brightness(colorfgbg.as_deref(), can_probe);
        Self::from_brightness(fallback, None)
    }

    pub fn from_env_or_home(ride_home: Option<&Path>) -> Self {
        let env_theme = std::env::var("RIDE_THEME").ok();
        let file_theme =
            ride_home.and_then(|root| std::fs::read_to_string(root.join("gui-theme")).ok());
        let brightness = resolve_explicit_override(env_theme.as_deref(), file_theme.as_deref())
            .unwrap_or(ThemeBrightness::Dark);
        Self::from_brightness(brightness, None)
    }

    pub fn to_wit_palette(&self) -> ThemePalette {
        ThemePalette {
            bg: encode_color(Color::Reset),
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
        }
    }
}

pub fn parse_theme_pref(raw: &str) -> Option<ThemeBrightness> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => Some(ThemeBrightness::Light),
        "dark" => Some(ThemeBrightness::Dark),
        _ => None,
    }
}

pub fn resolve_explicit_override(
    env_theme: Option<&str>,
    file_theme: Option<&str>,
) -> Option<ThemeBrightness> {
    env_theme
        .and_then(parse_theme_pref)
        .or_else(|| file_theme.and_then(parse_theme_pref))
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

fn fallback_brightness(colorfgbg: Option<&str>, is_interactive_tty: bool) -> ThemeBrightness {
    if let Some(b) = colorfgbg.and_then(parse_colorfgbg) {
        return b;
    }
    #[cfg(target_os = "macos")]
    if is_interactive_tty
        && std::env::var_os("SSH_TTY").is_none()
        && std::env::var_os("SSH_CONNECTION").is_none()
        && let Some(b) = macos_appearance_brightness()
    {
        return b;
    }
    let _ = is_interactive_tty;
    ThemeBrightness::Dark
}

#[cfg(target_os = "macos")]
fn macos_appearance_brightness() -> Option<ThemeBrightness> {
    use std::process::{Command, Stdio};
    let output = Command::new("defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        if stdout.trim().eq_ignore_ascii_case("dark") {
            return Some(ThemeBrightness::Dark);
        }
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.contains("does not exist") {
        Some(ThemeBrightness::Light)
    } else {
        None
    }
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
    let tinted = lerp_tuple(bg, (168, 178, 194), 0.60);
    (
        tinted.0.min((bg.0 as f32 * 0.85).round() as u8),
        tinted.1.min((bg.1 as f32 * 0.85).round() as u8),
        tinted.2.min((bg.2 as f32 * 0.85).round() as u8),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_prefs_and_colorfgbg_cleanly() {
        assert_eq!(parse_theme_pref("light"), Some(ThemeBrightness::Light));
        assert_eq!(parse_theme_pref(" DARK "), Some(ThemeBrightness::Dark));
        assert_eq!(parse_theme_pref("system"), None);
        assert_eq!(parse_theme_pref(""), None);

        assert_eq!(
            resolve_explicit_override(Some("light"), Some("dark")),
            Some(ThemeBrightness::Light)
        );
        assert_eq!(
            resolve_explicit_override(Some("system"), Some("light")),
            Some(ThemeBrightness::Light)
        );
        assert_eq!(resolve_explicit_override(None, Some("system")), None);

        assert_eq!(parse_colorfgbg("0;15"), Some(ThemeBrightness::Light));
        assert_eq!(parse_colorfgbg("15;0"), Some(ThemeBrightness::Dark));
        assert_eq!(parse_colorfgbg("0;7"), Some(ThemeBrightness::Light));
        assert_eq!(parse_colorfgbg("15;default;8"), Some(ThemeBrightness::Dark));
        assert_eq!(parse_colorfgbg("invalid"), None);
    }

    #[test]
    fn derives_light_and_dark_ladders_from_measured_terminal_bg() {
        let light = SurfaceTheme::light(Some((253, 246, 227)));
        assert_eq!(light.canvas_bg_rgb, (253, 246, 227));
        assert!(light.shadow_tint.0 < 253 && light.shadow_tint.1 < 246);
        assert!(light.scrim_target.0 > 180 && light.scrim_target.2 > 180);

        let dark = SurfaceTheme::dark(Some((30, 30, 46)));
        assert_eq!(dark.canvas_bg_rgb, (30, 30, 46));
        assert!(dark.shadow_tint.0 < 30 && dark.shadow_tint.2 < 46);

        let wit = light.to_wit_palette();
        assert_eq!(wit.bg, encode_color(Color::Reset));
        assert_eq!(wit.accent, encode_color(light.accent));
    }
}
