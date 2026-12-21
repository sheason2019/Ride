pub mod commands;
pub mod error;
pub mod events;
pub mod ext_host;
pub mod protocol;
pub mod vibrancy;

use commands::HostState;
use protocol::media_scheme::handle_media_request;
use protocol::mod_scheme::handle_mod_request_with_modules;
use ride_kernel::RidePaths;
#[cfg(desktop)]
use tauri::Emitter;
use tauri::{Manager, RunEvent, WindowEvent};

#[cfg(target_os = "linux")]
fn start_linux_media_proxy(app_handle: tauri::AppHandle) {
    let resolver_handle = app_handle.clone();
    let resolver: protocol::media_proxy::MediaResolver =
        std::sync::Arc::new(move |scope: String, rel: String| {
            let handle = resolver_handle.clone();
            Box::pin(async move {
                let client = handle
                    .try_state::<HostState>()
                    .and_then(|state| state.optional_client())?;
                let path = commands::media::resolve_media_file(&client, &scope, &rel)
                    .await
                    .ok()?;
                path.is_file().then_some(path)
            })
        });
    if let Some(state) = app_handle.try_state::<HostState>()
        && let Ok(server) = protocol::media_proxy::start_media_proxy(resolver)
    {
        state.set_media_proxy(server);
    }
}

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
    let builder = apply_platform_init_script(
        tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_opener::init())
            .manage(HostState::default()),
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
        }
        #[cfg(target_os = "linux")]
        start_linux_media_proxy(app.handle().clone());
        let boot_handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            if let Some(state) = boot_handle.try_state::<HostState>() {
                commands::boot::ensure_booted(&state).await;
            }
        });
        Ok(())
    })
    .register_asynchronous_uri_scheme_protocol("ride-mod", |ctx, request, responder| {
        let client = ctx
            .app_handle()
            .try_state::<HostState>()
            .and_then(|state| state.optional_client());
        let (paths, modules) = client
            .map(|c| (c.paths().clone(), c.current_modules()))
            .unwrap_or_else(|| (RidePaths::default(), Vec::new()));
        tauri::async_runtime::spawn_blocking(move || {
            responder.respond(handle_mod_request_with_modules(&paths, &modules, &request));
        });
    })
    .register_asynchronous_uri_scheme_protocol("ride-media", |ctx, request, responder| {
        let client = ctx
            .app_handle()
            .try_state::<HostState>()
            .and_then(|state| state.optional_client());
        tauri::async_runtime::spawn(async move {
            responder.respond(handle_media_request(client, request).await);
        });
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
        commands::daemon::daemons_load,
        commands::daemon::daemon_list,
        commands::daemon::daemon_probe,
        commands::daemon::daemon_login,
        commands::daemon::daemon_connect,
        commands::daemon::daemon_switch,
        commands::daemon::daemon_reconnect,
        commands::daemon::daemon_remember,
        commands::daemon::daemon_forget,
        commands::daemon::daemon_url,
        commands::daemon::daemon_is_loopback,
        commands::daemon::daemon_token,
        commands::bundles::sync_bundles,
        commands::bundles::bundles_list,
        commands::bundles::bundle_install_bytes,
        commands::bundles::bundle_install_path,
        commands::bundles::bundle_inspect_remote,
        commands::bundles::bundle_install_url,
        commands::bundles::bundle_upgrade,
        commands::bundles::bundle_rollback,
        commands::bundles::bundle_gc,
        commands::bundles::bundle_set_enabled,
        commands::bundles::bundle_remove,
        commands::bundles::bundle_version,
        commands::bundles::bundle_catalog,
        commands::bundles::ui_modules_list,
        commands::ext::module_ext_http,
        commands::ext::module_rpc,
        commands::ext::module_stream_subscribe,
        commands::ext::module_stream_unsubscribe,
        commands::media::media_stream_info,
    ]);

    let app = builder
        .build(tauri::generate_context!())
        .expect("error while building Ride Tauri application");

    app.run(handle_run_event);
}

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
        .on_new_window(move |url, _features| {
            if crate::ext_host::validate_remote_web_url(url.as_str()).is_ok() {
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
        && let Some(window) = app_handle.get_webview_window("main")
        && let (Ok(fullscreen), Ok(maximized)) = (window.is_fullscreen(), window.is_maximized())
        && let Some(state) = app_handle.try_state::<HostState>()
        && state.record_window_state(fullscreen, maximized)
    {
        let _ = app_handle.emit(
            "ride://window-state",
            serde_json::json!({
                "fullscreen": fullscreen,
                "maximized": maximized,
            }),
        );
    }

    #[cfg(desktop)]
    if let RunEvent::WindowEvent {
        label,
        event: WindowEvent::CloseRequested { .. },
        ..
    } = &event
        && label == "main"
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
