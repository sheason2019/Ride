use tauri::Theme;
use tauri::utils::config::WindowEffectsConfig;
#[cfg(target_os = "macos")]
use tauri::window::EffectState;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use tauri::window::{Effect, EffectsBuilder};
#[cfg(desktop)]
use tauri::{Manager, WebviewWindow};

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

#[cfg(target_os = "windows")]
#[repr(C)]
struct DwmMargins {
    cx_left_width: i32,
    cx_right_width: i32,
    cy_top_height: i32,
    cy_bottom_height: i32,
}

#[cfg(target_os = "windows")]
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmExtendFrameIntoClientArea(hwnd: *mut std::ffi::c_void, margins: *const DwmMargins)
    -> i32;
}

#[cfg(target_os = "windows")]
fn extend_windows_dwm_glass_frame(window: &WebviewWindow) {
    if let Ok(hwnd) = window.hwnd()
        && !hwnd.0.is_null()
    {
        let margins = DwmMargins {
            cx_left_width: -1,
            cx_right_width: -1,
            cy_top_height: -1,
            cy_bottom_height: -1,
        };
        // SAFETY: `hwnd` is a live top-level Win32 window handle owned by `window`,
        // and `margins` points to a valid stack-allocated `MARGINS`-compatible struct
        // for the duration of the synchronous DWM call.
        unsafe {
            let _ = DwmExtendFrameIntoClientArea(hwnd.0, &raw const margins);
        }
    }
}

pub fn platform_window_effects() -> Option<WindowEffectsConfig> {
    #[cfg(target_os = "macos")]
    {
        Some(
            EffectsBuilder::new()
                .effect(Effect::HudWindow)
                .state(EffectState::Active)
                .radius(14.0)
                .build(),
        )
    }
    #[cfg(target_os = "windows")]
    {
        Some(
            EffectsBuilder::new()
                .effect(Effect::Acrylic)
                .color(tauri::window::Color(0, 0, 0, 1))
                .build(),
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(desktop)]
pub fn apply_window_theme(window: &WebviewWindow, theme: Option<&str>) -> Result<(), tauri::Error> {
    let parsed = theme.and_then(parse_window_theme);
    window.set_theme(parsed)?;
    window.app_handle().set_theme(parsed);
    #[cfg(target_os = "windows")]
    extend_windows_dwm_glass_frame(window);
    if let Some(effects) = platform_window_effects() {
        let _ = window.set_effects(effects);
    }
    Ok(())
}

#[cfg(desktop)]
pub fn apply_native_window_chrome(window: &WebviewWindow, initial_theme: Option<&str>) {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let _ = window.set_decorations(false);

    #[cfg(target_os = "windows")]
    extend_windows_dwm_glass_frame(window);

    #[cfg(not(target_os = "windows"))]
    let _ = window.set_background_color(Some(tauri::window::Color(0, 0, 0, 0)));
    if initial_theme.is_some() {
        let _ = apply_window_theme(window, initial_theme);
    } else if let Some(effects) = platform_window_effects() {
        let _ = window.set_effects(effects);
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
            let cfg = effects.expect("macOS should configure HudWindow vibrancy");
            assert_eq!(cfg.effects, vec![Effect::HudWindow]);
            assert_eq!(cfg.state, Some(EffectState::Active));
            assert_eq!(cfg.radius, Some(14.0));
            assert!(native_vibrancy_supported());
        }

        #[cfg(target_os = "windows")]
        {
            let cfg = effects.expect("Windows should configure Acrylic vibrancy");
            assert_eq!(cfg.effects, vec![Effect::Acrylic]);
            assert_eq!(cfg.color, Some(tauri::window::Color(0, 0, 0, 1)));
            assert!(native_vibrancy_supported());
        }

        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            assert!(effects.is_none());
            assert!(!native_vibrancy_supported());
        }
    }

    #[test]
    fn default_capability_allows_window_dragging_and_maximize_toggle() {
        let cap: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json"))
                .expect("capabilities/default.json must be valid JSON");
        let perms = cap["permissions"]
            .as_array()
            .expect("permissions array must exist")
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>();
        assert!(
            perms.contains(&"core:window:allow-start-dragging"),
            "capabilities/default.json must allow core:window:allow-start-dragging"
        );
        assert!(
            perms.contains(&"core:window:allow-toggle-maximize"),
            "capabilities/default.json must allow core:window:allow-toggle-maximize"
        );
        assert!(
            !perms.contains(&"opener:default"),
            "capabilities/default.json must not expose opener:default to WebView JS"
        );
    }

    #[test]
    fn tauri_conf_sets_aligned_macos_traffic_light_position() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json"))
            .expect("tauri.conf.json must be valid JSON");
        let win = conf["app"]["windows"]
            .as_array()
            .and_then(|windows| windows.first())
            .expect("tauri.conf.json must declare a main window");
        assert_eq!(win["titleBarStyle"].as_str(), Some("Overlay"));
        assert_eq!(win["hiddenTitle"].as_bool(), Some(true));
        assert_eq!(win["trafficLightPosition"]["x"].as_f64(), Some(12.0));
        assert_eq!(win["trafficLightPosition"]["y"].as_f64(), Some(20.0));
    }
}
