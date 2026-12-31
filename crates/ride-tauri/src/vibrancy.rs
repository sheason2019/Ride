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
                .effect(Effect::UnderWindowBackground)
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

#[cfg(target_os = "macos")]
mod macos_fullscreen {
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSAnimatablePropertyContainer, NSAnimationContext, NSView, NSWindow, NSWindowButton,
        NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
        NSWindowWillEnterFullScreenNotification, NSWindowWillExitFullScreenNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter};
    use tauri::{Manager, WebviewWindow};

    use crate::commands::HostState;

    const FADE_IN_DURATION_SECS: f64 = 0.16;

    static TRAFFIC_LIGHT_HIDE_GEN: AtomicU64 = AtomicU64::new(0);
    static TRAFFIC_LIGHTS_AWAITING_REVEAL: AtomicBool = AtomicBool::new(false);

    pub fn should_hide_traffic_lights_on_transition(
        prev_fullscreen: Option<bool>,
        fullscreen: bool,
    ) -> bool {
        prev_fullscreen == Some(true) && !fullscreen
    }

    pub fn should_reapply_traffic_lights_after_did_exit(awaiting_reveal: bool) -> bool {
        !awaiting_reveal
    }

    fn titlebar_container_view(window: &WebviewWindow) -> Option<Retained<NSView>> {
        let ptr = window.ns_window().ok()?;
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `window.ns_window()` returns a non-null `NSWindow*` owned by the live
        // `WebviewWindow`, and callers invoke this helper strictly on the macOS main thread.
        let ns_window: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
        let close = ns_window.standardWindowButton(NSWindowButton::CloseButton)?;
        // SAFETY: Walking `superview` from AppKit's standard close button on the main thread
        // traverses the live `NSTitlebarView` -> `NSTitlebarContainerView` hierarchy.
        unsafe {
            close
                .superview()
                .and_then(|v: Retained<NSView>| v.superview())
        }
    }

    fn reapply_configured_traffic_light_inset(window: &WebviewWindow) {
        if window.is_fullscreen().unwrap_or(true) {
            return;
        }
        let Some((x, y)) = window
            .app_handle()
            .config()
            .app
            .windows
            .first()
            .and_then(|w| w.traffic_light_position.as_ref())
            .map(|p| (p.x, p.y))
        else {
            return;
        };
        let Ok(ptr) = window.ns_window() else {
            return;
        };
        if ptr.is_null() {
            return;
        }
        // SAFETY: `window.ns_window()` returns a non-null `NSWindow*` owned by the live
        // `WebviewWindow`, and callers invoke this helper strictly on the macOS main thread.
        let ns_window: &NSWindow = unsafe { &*(ptr as *const NSWindow) };
        let Some(close) = ns_window.standardWindowButton(NSWindowButton::CloseButton) else {
            return;
        };
        let Some(miniaturize) = ns_window.standardWindowButton(NSWindowButton::MiniaturizeButton)
        else {
            return;
        };
        let zoom = ns_window.standardWindowButton(NSWindowButton::ZoomButton);
        let Some(titlebar_container) = titlebar_container_view(window) else {
            return;
        };

        let close_height = close.frame().size.height;
        let title_bar_frame_height = close_height + y;
        let mut title_bar_rect = titlebar_container.frame();
        title_bar_rect.size.height = title_bar_frame_height;
        title_bar_rect.origin.y = ns_window.frame().size.height - title_bar_frame_height;
        titlebar_container.setFrame(title_bar_rect);
        // Synchronously flush the `NSThemeFrame` subtree layout pass before pinning horizontal
        // origins, otherwise a deferred `-[NSTitlebarView layout]` overwrites them on display.
        // SAFETY: Calling `superview` on the live `NSTitlebarContainerView` on the main thread
        // returns its owning `NSThemeFrame`.
        if let Some(theme_frame) = unsafe { titlebar_container.superview() } {
            theme_frame.layoutSubtreeIfNeeded();
        } else {
            titlebar_container.layoutSubtreeIfNeeded();
        }

        let close_rect = close.frame();
        let raw_spacing = miniaturize.frame().origin.x - close_rect.origin.x;
        let space_between = if raw_spacing > 0.0 { raw_spacing } else { 20.0 };
        let mut buttons = vec![close, miniaturize];
        if let Some(zoom) = zoom {
            buttons.push(zoom);
        }
        for (i, button) in buttons.into_iter().enumerate() {
            let mut rect = button.frame();
            rect.origin.x = x + (i as f64 * space_between);
            button.setFrameOrigin(rect.origin);
        }
    }

    pub fn enforce_traffic_lights_hidden_if_awaiting(window: &WebviewWindow) {
        if !TRAFFIC_LIGHTS_AWAITING_REVEAL.load(Ordering::Acquire) {
            return;
        }
        if let Some(container) = titlebar_container_view(window) {
            container.setAlphaValue(0.0);
        }
    }

    pub fn hide_traffic_lights_for_fullscreen_exit(window: &WebviewWindow, failsafe_ms: u64) {
        TRAFFIC_LIGHTS_AWAITING_REVEAL.store(true, Ordering::Release);
        let hide_gen = TRAFFIC_LIGHT_HIDE_GEN.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(container) = titlebar_container_view(window) {
            container.setAlphaValue(0.0);
        }

        let win = window.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(failsafe_ms)).await;
            let win2 = win.clone();
            let _ = win.run_on_main_thread(move || {
                if TRAFFIC_LIGHT_HIDE_GEN.load(Ordering::Acquire) == hide_gen {
                    restore_traffic_lights_immediately(&win2);
                }
            });
        });
    }

    pub fn restore_traffic_lights_immediately(window: &WebviewWindow) {
        TRAFFIC_LIGHTS_AWAITING_REVEAL.store(false, Ordering::Release);
        TRAFFIC_LIGHT_HIDE_GEN.fetch_add(1, Ordering::AcqRel);
        if let Some(container) = titlebar_container_view(window) {
            container.setAlphaValue(1.0);
        }
        reapply_configured_traffic_light_inset(window);
    }

    pub fn fade_in_traffic_lights(window: &WebviewWindow) {
        TRAFFIC_LIGHTS_AWAITING_REVEAL.store(false, Ordering::Release);
        TRAFFIC_LIGHT_HIDE_GEN.fetch_add(1, Ordering::AcqRel);
        let Some(container) = titlebar_container_view(window) else {
            return;
        };
        container.setAlphaValue(0.0);

        let group = RcBlock::new(move |ctx_ptr: NonNull<NSAnimationContext>| {
            // SAFETY: AppKit passes a valid non-null `NSAnimationContext` pointer for the
            // duration of the synchronous `runAnimationGroup:` callback on the main thread.
            let ctx = unsafe { ctx_ptr.as_ref() };
            ctx.setDuration(FADE_IN_DURATION_SECS);
            ctx.setAllowsImplicitAnimation(false);
            container.animator().setAlphaValue(1.0);
        });
        let win_done = window.clone();
        let done = RcBlock::new(move || {
            reapply_configured_traffic_light_inset(&win_done);
        });
        NSAnimationContext::runAnimationGroup_completionHandler(&group, Some(&done));
        // Pin origins after starting the container alpha animation so Frame 0 displays at Option A.
        reapply_configured_traffic_light_inset(window);
    }

    pub fn install_macos_fullscreen_observers<F>(
        window: &WebviewWindow,
        app_handle: tauri::AppHandle,
        on_sync: F,
    ) where
        F: Fn(&tauri::AppHandle) + Send + Sync + Copy + 'static,
    {
        let Ok(ptr) = window.ns_window() else {
            return;
        };
        if ptr.is_null() {
            return;
        }
        // SAFETY: `window.ns_window()` returns a live `NSWindow*` cast to `&AnyObject` solely
        // for filtering `NSNotificationCenter` observer registration on the main thread.
        let ns_obj: &AnyObject = unsafe { &*(ptr as *const AnyObject) };
        let center = NSNotificationCenter::defaultCenter();

        let will_enter_handle = app_handle.clone();
        let will_enter_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            if let Some(state) = will_enter_handle.try_state::<HostState>() {
                state.mark_macos_entering_fullscreen();
            }
            if let Some(win) = will_enter_handle.get_webview_window("main") {
                restore_traffic_lights_immediately(&win);
                // Switch the WebView canvas to its opaque fullscreen material
                // *before* macOS lifts the window onto a black fullscreen Space,
                // avoiding the grey-to-white jump when `DidEnterFullScreen` lands.
                let _ = win.eval("document.documentElement.dataset.fullscreen = 'true';");
            }
        });
        // SAFETY: `will_enter_block` is a `Send`-safe `RcBlock` matching AppKit's notification
        // signature, filtered to the live `ns_obj`, and its token is leaked for app lifetime.
        let will_enter_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowWillEnterFullScreenNotification),
                Some(ns_obj),
                None,
                &will_enter_block,
            )
        };

        let did_enter_handle = app_handle.clone();
        let did_enter_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            if let Some(state) = did_enter_handle.try_state::<HostState>() {
                state.clear_macos_entering_fullscreen();
            }
            on_sync(&did_enter_handle);
        });
        // SAFETY: `did_enter_block` is a `Send`-safe `RcBlock` matching AppKit's notification
        // signature, filtered to the live `ns_obj`, and its token is leaked for app lifetime.
        let did_enter_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidEnterFullScreenNotification),
                Some(ns_obj),
                None,
                &did_enter_block,
            )
        };

        let will_exit_handle = app_handle.clone();
        let will_exit_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            if let Some(state) = will_exit_handle.try_state::<HostState>() {
                state.clear_macos_entering_fullscreen();
            }
            if let Some(win) = will_exit_handle.get_webview_window("main") {
                hide_traffic_lights_for_fullscreen_exit(&win, 2000);
            }
        });
        // SAFETY: `will_exit_block` is a `Send`-safe `RcBlock` matching AppKit's notification
        // signature, filtered to the live `ns_obj`, and its token is leaked for app lifetime.
        let will_exit_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowWillExitFullScreenNotification),
                Some(ns_obj),
                None,
                &will_exit_block,
            )
        };

        let did_exit_handle = app_handle;
        let did_exit_block = RcBlock::new(move |_notif: NonNull<NSNotification>| {
            on_sync(&did_exit_handle);
            // Never re-hide lights if reveal already completed before `DidExitFullScreen` arrived;
            // only re-pin the configured inset when AppKit performs its final exit layout pass.
            if should_reapply_traffic_lights_after_did_exit(
                TRAFFIC_LIGHTS_AWAITING_REVEAL.load(Ordering::Acquire),
            ) && let Some(win) = did_exit_handle.get_webview_window("main")
            {
                reapply_configured_traffic_light_inset(&win);
            }
        });
        // SAFETY: `did_exit_block` is a `Send`-safe `RcBlock` matching AppKit's notification
        // signature, filtered to the live `ns_obj`, and its token is leaked for app lifetime.
        let did_exit_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidExitFullScreenNotification),
                Some(ns_obj),
                None,
                &did_exit_block,
            )
        };

        // Keep observers registered for the lifetime of the application.
        std::mem::forget(will_enter_token);
        std::mem::forget(did_enter_token);
        std::mem::forget(will_exit_token);
        std::mem::forget(did_exit_token);
    }
}

#[cfg(target_os = "macos")]
pub use macos_fullscreen::{
    enforce_traffic_lights_hidden_if_awaiting, fade_in_traffic_lights,
    hide_traffic_lights_for_fullscreen_exit, install_macos_fullscreen_observers,
    restore_traffic_lights_immediately, should_hide_traffic_lights_on_transition,
    should_reapply_traffic_lights_after_did_exit,
};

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
        assert_eq!(win["trafficLightPosition"]["x"].as_f64(), Some(14.0));
        assert_eq!(win["trafficLightPosition"]["y"].as_f64(), Some(24.0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_fullscreen_exit_gate_prevents_late_did_exit_rehide() {
        // An un-revealed true -> false transition must hide traffic lights.
        assert!(should_hide_traffic_lights_on_transition(Some(true), false));
        assert!(!should_hide_traffic_lights_on_transition(
            Some(false),
            false
        ));
        assert!(!should_hide_traffic_lights_on_transition(Some(true), true));
        assert!(!should_hide_traffic_lights_on_transition(None, false));

        // While awaiting reveal, did_exit must not override the hidden state;
        // once reveal has completed (awaiting_reveal == false), did_exit only reapplies inset.
        assert!(!should_reapply_traffic_lights_after_did_exit(true));
        assert!(should_reapply_traffic_lights_after_did_exit(false));
    }
}
