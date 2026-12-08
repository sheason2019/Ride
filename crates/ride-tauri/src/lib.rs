pub mod commands;
pub mod error;
pub mod events;
pub mod prefs;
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
    let resolver: protocol::media_proxy::MediaResolver =
        std::sync::Arc::new(move |scope: String, rel: String| {
            let handle = app_handle.clone();
            Box::pin(async move {
                let client = handle
                    .try_state::<HostState>()
                    .and_then(|state| state.optional_client())?;
                let path = client.media_path(&scope, &rel).await.ok()?;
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
    let builder = apply_platform_init_script(
        tauri::Builder::default()
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_opener::init())
            .manage(HostState::default()),
    )
    .setup(|app| {
        #[cfg(desktop)]
        if let Some(window) = app.get_webview_window("main") {
            let initial_theme = prefs::load_prefs().ok().map(|p| p.theme);
            vibrancy::apply_native_window_chrome(&window, initial_theme.as_deref());
        }
        #[cfg(target_os = "linux")]
        start_linux_media_proxy(app.handle().clone());
        let _ = app;
        Ok(())
    })
    .register_asynchronous_uri_scheme_protocol("ride-mod", |ctx, request, responder| {
        let client = ctx
            .app_handle()
            .try_state::<HostState>()
            .and_then(|state| state.optional_client());
        let (paths, ui_modules) = client
            .map(|c| (c.paths().clone(), c.current_ui_modules()))
            .unwrap_or_else(|| (RidePaths::default(), Vec::new()));
        tauri::async_runtime::spawn_blocking(move || {
            responder.respond(handle_mod_request_with_modules(
                &paths,
                &ui_modules,
                &request,
            ));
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
        commands::boot::boot_start,
        commands::boot::declare_machine,
        commands::boot::prefs_load,
        commands::boot::prefs_save,
        commands::boot::window_action,
        commands::boot::window_set_theme,
        commands::boot::get_system_insets,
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
        commands::bundles::seed_bundled_assets,
        commands::bundles::sync_bundles,
        commands::bundles::bundles_list,
        commands::bundles::bundle_install_bytes,
        commands::bundles::bundle_install_path,
        commands::bundles::bundle_install_url,
        commands::bundles::bundle_upgrade,
        commands::bundles::bundle_set_enabled,
        commands::bundles::bundle_remove,
        commands::bundles::bundle_version,
        commands::bundles::ui_modules_list,
        commands::session::subscribe_host_events,
        commands::session::select,
        commands::session::unselect,
        commands::session::selected,
        commands::session::open_sub_agent,
        commands::session::row_count,
        commands::session::prompt_at,
        commands::session::watch_row,
        commands::session::live_state,
        commands::session::send_chat,
        commands::session::interrupt,
        commands::session::compact,
        commands::session::withdraw,
        commands::session::run_slash,
        commands::session::resolve_slash,
        commands::session::start_agent,
        commands::session::create_agent,
        commands::session::get_agent,
        commands::session::delete_agent,
        commands::session::set_model,
        commands::session::set_effort,
        commands::session::export_agent,
        commands::session::import_bundle,
        commands::config::meta,
        commands::config::get_config,
        commands::config::save_config,
        commands::config::reload_config,
        commands::config::config_issues,
        commands::config::export_settings,
        commands::config::import_settings,
        commands::ext::ext_http,
        commands::ext::module_ext_http,
        commands::ext::module_rpc,
        commands::storage::module_storage_get,
        commands::storage::module_storage_set,
        commands::storage::module_storage_remove,
        commands::storage::module_storage_keys,
        commands::media::upload_media_bytes,
        commands::media::upload_media_path,
        commands::media::media_stream_info,
        commands::media::media_size,
        commands::media::media_path,
        commands::media::media_ok,
    ]);

    let app = builder
        .build(tauri::generate_context!())
        .expect("error while building Ride Tauri application");

    app.run(handle_run_event);
}

fn handle_run_event(app_handle: &tauri::AppHandle, event: RunEvent) {
    #[cfg(target_os = "android")]
    if let RunEvent::ActivityRequested { activity_id, .. } = &event {
        if app_handle.get_webview_window("main").is_none() {
            let _ = tauri::WebviewWindowBuilder::new(
                app_handle,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .activity_id(*activity_id)
            .use_https_scheme(true)
            .build();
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
