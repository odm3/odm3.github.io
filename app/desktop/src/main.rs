// Event Results Publisher: a small window and tray icon around the publisher in c2pub-core.
// Closing the window keeps it running in the tray / menu bar; it starts at login (minimised) once installed.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use c2pub_core::{Shared, Status};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

struct AppState(Arc<Shared>);

#[tauri::command]
fn get_status(state: tauri::State<'_, AppState>) -> Status {
    state.0.status()
}

#[tauri::command]
fn set_c2_url(state: tauri::State<'_, AppState>, url: String) {
    state.0.set_c2_url(&url);
}

#[tauri::command]
fn set_event_override(state: tauri::State<'_, AppState>, code: String) {
    state.0.set_event_override(&code);
}

#[tauri::command]
fn get_event_override(state: tauri::State<'_, AppState>) -> String {
    state.0.config().event_code_override
}

#[tauri::command]
fn publish_awards(state: tauri::State<'_, AppState>) {
    state.0.publish_awards();
}

#[tauri::command]
fn republish_schedule(state: tauri::State<'_, AppState>) {
    state.0.republish_schedule();
}

#[tauri::command]
fn set_release_code(state: tauri::State<'_, AppState>, code: String) {
    state.0.set_release_code(&code);
}

#[tauri::command]
fn check_now(state: tauri::State<'_, AppState>) {
    state.0.check_now();
}

#[tauri::command]
fn register_again(state: tauri::State<'_, AppState>) {
    state.0.register_again();
}

#[tauri::command]
fn open_url(app: AppHandle, url: String) -> Result<(), String> {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return Err("Only web links can be opened.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_autostart(app: AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

#[tauri::command]
fn set_autostart(app: AppHandle, on: bool) -> Result<(), String> {
    let al = app.autolaunch();
    if on { al.enable() } else { al.disable() }.map_err(|e| e.to_string())
}

fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show(app)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec!["--minimized"])))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            let handle = app.handle().clone();
            let shared = c2pub_core::start(
                dir.clone(),
                Box::new(move |title, body| {
                    let _ = handle.notification().builder().title(title).body(body).show();
                }),
            );
            app.manage(AppState(shared));

            // Start with Windows by default (set once; the checkbox in the window can turn it off).
            let marker = dir.join("autostart-set");
            if !marker.exists() {
                let _ = app.autolaunch().enable();
                let _ = std::fs::write(&marker, b"1");
            }

            let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit (stops publishing)", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip("Event Results Publisher")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        show(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            if !std::env::args().any(|a| a == "--minimized") {
                show(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // keep publishing in the tray
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_status,
            set_c2_url,
            set_event_override,
            get_event_override,
            check_now,
            register_again,
            publish_awards,
            republish_schedule,
            set_release_code,
            open_url,
            get_autostart,
            set_autostart
        ])
        .build(tauri::generate_context!())
        .expect("error while starting the publisher")
        .run(|_app, _event| {
            // macOS: clicking the Dock icon brings the (hidden) window back
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                show(_app);
            }
        });
}
