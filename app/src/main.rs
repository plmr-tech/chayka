#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod api;

use std::path::PathBuf;

use tauri::{
    AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

fn profile_argument() -> Option<PathBuf> {
    let mut args = std::env::args_os().skip(1);
    while let Some(a) = args.next() {
        if a == "--profile" {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

/// A folder `chayka-data` next to the program makes it portable.
fn portable_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.join("chayka-data");
    dir.is_dir().then_some(dir)
}

pub fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_env("CHAYKA_LOG").unwrap_or_else(|_| "off".into()))
        .init();
    let own_profile = profile_argument().or_else(portable_dir);
    let mut builder = tauri::Builder::default();
    if own_profile.is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)));
    }
    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![api::call, api::preview])
        .setup(move |app| {
            let dir = match own_profile {
                Some(d) => std::path::absolute(d)?,
                None => app.path().app_local_data_dir()?,
            };
            let web_data = dir.join("webview");
            app.manage(api::App::new(app.handle(), dir));
            let window = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("Chayka")
                .inner_size(1080.0, 720.0)
                .min_inner_size(760.0, 520.0)
                .center()
                .data_directory(web_data)
                .on_navigation(|url| matches!(url.scheme(), "tauri" | "about") || url.host_str() == Some("tauri.localhost"))
                .build()?;

            let open = MenuItem::with_id(app, "open", "Open Chayka", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let mut tray = TrayIconBuilder::with_id("tray")
                .tooltip("Chayka")
                .menu(&Menu::with_items(app, &[&open, &quit])?)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        show(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            let has_tray = tray.build(app).is_ok();

            let handle = app.handle().clone();
            window.clone().on_window_event(move |e| {
                if let WindowEvent::CloseRequested { api, .. } = e
                    && has_tray
                    && handle.state::<api::App>().close_to_tray()
                {
                    api.prevent_close();
                    let _ = window.hide();
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("cannot start Chayka");
}
