#[cfg(target_os = "android")]
mod android_entry;
pub mod commands;
pub mod error;
pub mod events;
pub mod ext_host;
mod shell_assets;
pub mod shell_stats;
#[cfg(desktop)]
mod tray;
pub mod vibrancy;

use commands::HostState;
#[cfg(desktop)]
use tauri::Emitter;
use tauri::{Manager, RunEvent, WindowEvent};

fn apply_platform_init_script<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        builder.append_invoke_initialization_script(";window.__RIDE_NATIVE_VIBRANCY__ = true;")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        builder
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    ride_kernel::ensure_rustls_provider();
    let mut builder = tauri::Builder::default();
    #[cfg(desktop)]
    {
        builder = builder
            .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
                tray::show_main_window(app);
            }))
            .plugin(tauri_plugin_updater::Builder::new().build());
    }
    let builder = apply_platform_init_script(
        builder
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_opener::init())
            .manage(HostState::shared()),
    )
    .setup(|app| {
        // tauri.conf.json declares the main window with `create: false` because Android
        // dev must serve http://tauri.localhost (an https origin blocks ws:// HMR as mixed
        // content), which the static config cannot express. Create it here on every
        // platform instead of relying on the runtime's default setup: on Android this is
        // the only creation path for a cold start, since ActivityRequested is not emitted
        // for the launching activity and the window then attaches to it by default.
        create_main_window(app.handle(), None)?;
        #[cfg(desktop)]
        if let Some(window) = app.get_webview_window("main") {
            let initial_theme = app
                .try_state::<HostState>()
                .and_then(|s| s.shared_state().get("theme"))
                .and_then(|v| v.as_str().map(str::to_string));
            vibrancy::apply_native_window_chrome(&window, initial_theme.as_deref());
            #[cfg(target_os = "macos")]
            vibrancy::install_macos_fullscreen_observers(
                &window,
                app.handle().clone(),
                sync_main_window_state,
            );
        }
        #[cfg(desktop)]
        {
            let initial_locale = app
                .try_state::<HostState>()
                .and_then(|s| s.shared_state().get("locale"))
                .and_then(|v| v.as_str().map(str::to_string));
            tray::setup_tray(app, initial_locale.as_deref())?;
        }
        let boot_handle = app.handle().clone();
        if let Some(state) = app.try_state::<HostState>() {
            state.set_app_handle(app.handle().clone());
        }
        tauri::async_runtime::spawn(async move {
            if let Some(state) = boot_handle.try_state::<HostState>() {
                commands::boot::ensure_booted(&state).await;
            }
        });
        Ok(())
    })
    .invoke_handler(tauri::generate_handler![
        commands::boot::boot_status,
        commands::boot::boot_retry,
        commands::boot::subscribe_host_events,
        commands::boot::state_load,
        commands::boot::state_patch,
        commands::boot::window_action,
        commands::boot::window_set_theme,
        commands::boot::get_system_insets,
        commands::central::centrals_load,
        commands::central::subscribe_central_statuses,
        commands::central::central_switch,
        commands::central::central_forget,
        commands::modules::sync_modules,
        commands::modules::modules_list,
        commands::modules::module_install_bytes,
        commands::modules::module_install_path,
        commands::modules::module_install_url,
        commands::modules::module_install_batch,
        commands::modules::candidate_list,
        commands::modules::candidate_subscribe,
        commands::modules::candidate_unsubscribe,
        commands::modules::candidate_set_enabled,
        commands::modules::candidate_refresh,
        commands::modules::candidate_upgrade,
        commands::modules::module_set_enabled,
        commands::modules::module_remove,
        commands::modules::module_version,
        commands::modules::about_info,
        commands::modules::subscribe_resource_stats,
        commands::modules::unsubscribe_resource_stats,
        commands::modules::ui_modules_list,
        commands::modules::module_web_target,
        commands::modules::permissions_pending,
        commands::modules::permission_resolve,
        commands::modules::permission_set_grant,
        commands::modules::permission_ensure,
        commands::updater::app_update_check,
        commands::updater::app_update_install,
    ]);

    let app = builder
        .build(shell_assets::take_tauri_context())
        .expect("error while building Ride Tauri application");

    app.run(handle_run_event);
}

pub const SUBFRAME_ROUTER_INIT_SCRIPT: &str = include_str!("subframe_router.js");

fn create_main_window(
    app_handle: &tauri::AppHandle,
    activity_id: Option<i32>,
) -> tauri::Result<tauri::WebviewWindow> {
    let window_config =
        app_handle
            .config()
            .app
            .windows
            .first()
            .cloned()
            .ok_or(tauri::Error::InvalidWebviewUrl(
                "tauri.conf.json declares no window",
            ))?;
    let opener_app = app_handle.clone();
    let builder = tauri::WebviewWindowBuilder::from_config(app_handle, &window_config)?
        // Android dev proxies the Vite server through the tauri custom protocol; an https
        // origin blocks the ws:// HMR socket as mixed content, so only Android dev uses
        // http. Android release and every other platform keep the https secure-context
        // origin from tauri.conf.json.
        .use_https_scheme(cfg!(not(all(target_os = "android", dev))))
        .initialization_script_for_all_frames(SUBFRAME_ROUTER_INIT_SCRIPT)
        .on_new_window(move |url, _features| {
            if matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some_and(|host| {
                    let h = host.to_ascii_lowercase();
                    h != "tauri.localhost"
                        && h != "asset.localhost"
                        && h != "ipc.localhost"
                        && !h.ends_with(".tauri.localhost")
                })
            {
                use tauri_plugin_opener::OpenerExt;
                let _ = opener_app.opener().open_url(url.as_str(), None::<&str>);
            }
            tauri::webview::NewWindowResponse::Deny
        });
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    let builder = builder.decorations(false);
    #[cfg(target_os = "windows")]
    let builder = builder.shadow(true);
    #[cfg(desktop)]
    let builder = match vibrancy::platform_window_effects() {
        Some(effects) => builder.effects(effects),
        None => builder,
    };
    // Only Android attaches a window to a specific activity; elsewhere the builder
    // attaches to the first unclaimed activity and callers pass `None`.
    #[cfg(target_os = "android")]
    let builder = match activity_id {
        Some(activity_id) => builder.activity_id(activity_id),
        None => builder,
    };
    #[cfg(not(target_os = "android"))]
    let _ = activity_id;
    builder.build()
}

#[cfg(desktop)]
fn sync_main_window_state(app_handle: &tauri::AppHandle) {
    let Some(window) = app_handle.get_webview_window("main") else {
        return;
    };
    let Some(state) = app_handle.try_state::<HostState>() else {
        return;
    };
    #[cfg(target_os = "macos")]
    if state.is_macos_entering_fullscreen() {
        return;
    }
    let (Ok(fullscreen), Ok(maximized)) = (window.is_fullscreen(), window.is_maximized()) else {
        return;
    };
    if let Some(prev_fullscreen) = state.record_window_state_transition(fullscreen, maximized) {
        #[cfg(target_os = "macos")]
        if vibrancy::should_hide_traffic_lights_on_transition(prev_fullscreen, fullscreen) {
            vibrancy::hide_traffic_lights_for_fullscreen_exit(&window, 900);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = prev_fullscreen;
        let _ = app_handle.emit(
            "ride://window-state",
            serde_json::json!({
                "fullscreen": fullscreen,
                "maximized": maximized,
            }),
        );
    } else {
        #[cfg(target_os = "macos")]
        vibrancy::enforce_traffic_lights_hidden_if_awaiting(&window);
    }
}

fn handle_run_event(app_handle: &tauri::AppHandle, event: RunEvent) {
    #[cfg(target_os = "android")]
    if let RunEvent::ActivityRequested { activity_id, .. } = &event {
        if app_handle.get_webview_window("main").is_none()
            && let Err(err) = create_main_window(app_handle, Some(*activity_id))
        {
            eprintln!("failed to create main window for activity {activity_id}: {err}");
        }
        return;
    }

    #[cfg(desktop)]
    if let RunEvent::WindowEvent {
        label,
        event: WindowEvent::Resized(_),
        ..
    } = &event
        && label == "main"
    {
        sync_main_window_state(app_handle);
    }

    #[cfg(desktop)]
    if let RunEvent::WindowEvent {
        label,
        event: WindowEvent::CloseRequested { api, .. },
        ..
    } = &event
        && label == "main"
    {
        api.prevent_close();
        if let Some(window) = app_handle.get_webview_window("main") {
            let _ = window.hide();
        }
    }

    #[cfg(target_os = "macos")]
    if let RunEvent::Reopen {
        has_visible_windows: false,
        ..
    } = &event
    {
        tray::show_main_window(app_handle);
    }

    #[cfg(desktop)]
    if let RunEvent::Exit = &event
        && let Some(state) = app_handle.try_state::<HostState>()
    {
        state.flush_on_suspend();
    }

    #[cfg(mobile)]
    if let RunEvent::WindowEvent {
        event: WindowEvent::Suspended | WindowEvent::Resumed,
        ..
    } = &event
    {
        if let Some(state) = app_handle.try_state::<HostState>() {
            match event {
                RunEvent::WindowEvent {
                    event: WindowEvent::Suspended,
                    ..
                } => state.flush_on_suspend(),
                RunEvent::WindowEvent {
                    event: WindowEvent::Resumed,
                    ..
                } => state.reconnect_if_ready(),
                _ => {}
            }
        }
        return;
    }

    if let RunEvent::Resumed = &event
        && let Some(state) = app_handle.try_state::<HostState>()
    {
        state.reconnect_if_ready();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn macos_info_plist_exempts_localhost_subdomains_only() {
        let plist = include_str!("../Info.plist");
        let compact: String = plist.chars().filter(|c| !c.is_whitespace()).collect();
        let localhost_idx = compact
            .find(
                "<key>NSAppTransportSecurity</key><dict><key>NSExceptionDomains</key><dict><key>localhost</key><dict>",
            )
            .expect(
                "Info.plist must configure NSAppTransportSecurity.NSExceptionDomains.localhost",
            );
        let localhost_dict = &compact[localhost_idx..];
        let dict_end = localhost_dict
            .find("</dict>")
            .expect("localhost exception dict must be closed");
        let localhost_entries = &localhost_dict[..dict_end];
        assert!(
            localhost_entries.contains("<key>NSIncludesSubdomains</key><true/>")
                && localhost_entries
                    .contains("<key>NSExceptionAllowsInsecureHTTPLoads</key><true/>"),
            "Info.plist localhost exception must set NSIncludesSubdomains and NSExceptionAllowsInsecureHTTPLoads to <true/>"
        );
        assert!(
            !plist.contains("NSAllowsArbitraryLoads"),
            "Info.plist must not disable ATS globally"
        );
    }

    #[test]
    fn subframe_router_init_script_guards_host_origins_and_handles_protocol() {
        let script = super::SUBFRAME_ROUTER_INIT_SCRIPT;
        for marker in [
            "__RIDE_SUBFRAME_ROUTER__",
            "ride:router-ready",
            "ride:router-back",
            "ride:router-back-state",
            "tauri.localhost",
            "asset.localhost",
            "ipc.localhost",
            ".tauri.localhost",
        ] {
            assert!(
                script.contains(marker),
                "subframe_router.js must contain `{marker}`"
            );
        }
    }
}
