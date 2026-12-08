use tauri::utils::config::WindowEffectsConfig;
#[cfg(target_os = "macos")]
use tauri::window::EffectState;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tauri::window::{Effect, EffectsBuilder};
use tauri::{Theme, WebviewWindow};

pub const fn native_vibrancy_supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows"))
}

pub fn parse_window_theme(theme: &str) -> Option<Theme> {
    match theme.trim().to_ascii_lowercase().as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        _ => None,
    }
}

pub fn platform_window_effects() -> Option<WindowEffectsConfig> {
    #[cfg(target_os = "macos")]
    {
        Some(
            EffectsBuilder::new()
                .effect(Effect::UnderWindowBackground)
                .state(EffectState::FollowsWindowActiveState)
                .radius(14.0)
                .build(),
        )
    }
    #[cfg(target_os = "windows")]
    {
        Some(EffectsBuilder::new().effect(Effect::Mica).build())
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(desktop)]
pub fn apply_native_window_chrome(window: &WebviewWindow, initial_theme: Option<&str>) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let _ = window.set_decorations(false);

    let _ = window.set_background_color(Some(tauri::window::Color(0, 0, 0, 0)));
    if let Some(effects) = platform_window_effects() {
        let _ = window.set_effects(effects);
    }
    if let Some(pref) = initial_theme {
        let _ = window.set_theme(parse_window_theme(pref));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_window_theme_preferences_cleanly() {
        assert_eq!(parse_window_theme("light"), Some(Theme::Light));
        assert_eq!(parse_window_theme(" DARK "), Some(Theme::Dark));
        assert_eq!(parse_window_theme("system"), None);
        assert_eq!(parse_window_theme(""), None);
        assert_eq!(parse_window_theme("unexpected"), None);
    }

    #[test]
    fn platform_effects_match_target_capabilities() {
        let effects = platform_window_effects();

        #[cfg(target_os = "macos")]
        {
            let cfg = effects.expect("macOS should configure UnderWindowBackground vibrancy");
            assert_eq!(cfg.effects, vec![Effect::UnderWindowBackground]);
            assert_eq!(cfg.state, Some(EffectState::FollowsWindowActiveState));
            assert_eq!(cfg.radius, Some(14.0));
            assert!(native_vibrancy_supported());
        }

        #[cfg(target_os = "windows")]
        {
            let cfg = effects.expect("Windows should configure Mica vibrancy");
            assert_eq!(cfg.effects, vec![Effect::Mica]);
            assert!(native_vibrancy_supported());
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            assert!(effects.is_none());
            assert!(!native_vibrancy_supported());
        }
    }
}
