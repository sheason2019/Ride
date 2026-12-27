use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager, Runtime};

pub const TRAY_ID: &str = "ride-tray";
const MENU_SHOW_ID: &str = "tray_show";
const MENU_QUIT_ID: &str = "tray_quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrayLabels {
    pub show: &'static str,
    pub quit: &'static str,
}

const LABELS_ZH: TrayLabels = TrayLabels {
    show: "显示 Ride",
    quit: "退出 Ride",
};

const LABELS_EN: TrayLabels = TrayLabels {
    show: "Show Ride",
    quit: "Quit Ride",
};

fn is_zh_locale(tag: &str) -> bool {
    let v = tag.trim().to_ascii_lowercase();
    v == "zh" || v.starts_with("zh-") || v.starts_with("zh_")
}

pub fn resolve_tray_labels(locale_pref: Option<&str>, system_is_zh: bool) -> TrayLabels {
    let normalized = locale_pref.map(|v| v.trim().to_ascii_lowercase());
    match normalized.as_deref() {
        Some(v) if is_zh_locale(v) => LABELS_ZH,
        Some(v) if v == "en" || v.starts_with("en-") || v.starts_with("en_") => LABELS_EN,
        _ if system_is_zh => LABELS_ZH,
        _ => LABELS_EN,
    }
}

fn system_locale_is_zh() -> bool {
    sys_locale::get_locale()
        .as_deref()
        .is_some_and(is_zh_locale)
}

fn build_tray_menu<R: Runtime>(
    app: &AppHandle<R>,
    locale_pref: Option<&str>,
) -> tauri::Result<Menu<R>> {
    let labels = resolve_tray_labels(locale_pref, system_locale_is_zh());
    let show = MenuItemBuilder::with_id(MENU_SHOW_ID, labels.show).build(app)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItemBuilder::with_id(MENU_QUIT_ID, labels.quit).build(app)?;
    MenuBuilder::new(app).items(&[&show, &sep, &quit]).build()
}

pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    let _ = window.show();
    let _ = window.set_focus();
}

pub fn update_tray_locale<R: Runtime>(app: &AppHandle<R>, locale_pref: Option<&str>) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let menu = match build_tray_menu(app, locale_pref) {
        Ok(menu) => menu,
        Err(err) => {
            eprintln!("warning: failed to build tray menu: {err}");
            return;
        }
    };
    if let Err(err) = tray.set_menu(Some(menu)) {
        eprintln!("warning: failed to update tray menu: {err}");
    }
}

pub fn setup_tray(app: &App, initial_locale: Option<&str>) -> tauri::Result<()> {
    let menu = build_tray_menu(app.handle(), initial_locale)?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Ride")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_SHOW_ID => show_main_window(app),
            MENU_QUIT_ID => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_zh_locale_tags_cleanly() {
        assert!(is_zh_locale("zh"));
        assert!(is_zh_locale("zh-Hans-CN"));
        assert!(is_zh_locale(" ZH_TW "));
        assert!(!is_zh_locale("en-US"));
        assert!(!is_zh_locale(""));
        assert!(!is_zh_locale("zhx"));
    }

    #[test]
    fn resolves_tray_labels_for_explicit_and_system_locales() {
        assert_eq!(resolve_tray_labels(Some("zh"), false), LABELS_ZH);
        assert_eq!(resolve_tray_labels(Some(" zh-CN "), false), LABELS_ZH);
        assert_eq!(resolve_tray_labels(Some("zh_Hans"), false), LABELS_ZH);
        assert_eq!(resolve_tray_labels(Some("en"), true), LABELS_EN);
        assert_eq!(resolve_tray_labels(Some("en-US"), true), LABELS_EN);
        assert_eq!(resolve_tray_labels(Some("en_GB"), true), LABELS_EN);

        assert_eq!(resolve_tray_labels(Some("system"), true), LABELS_ZH);
        assert_eq!(resolve_tray_labels(Some("system"), false), LABELS_EN);
        assert_eq!(resolve_tray_labels(None, true), LABELS_ZH);
        assert_eq!(resolve_tray_labels(None, false), LABELS_EN);
        assert_eq!(resolve_tray_labels(Some(""), true), LABELS_ZH);
        assert_eq!(resolve_tray_labels(Some("fr-FR"), false), LABELS_EN);
        assert_eq!(resolve_tray_labels(Some("fr-FR"), true), LABELS_ZH);
    }
}
