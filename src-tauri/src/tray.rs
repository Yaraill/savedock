use serde::Serialize;
use std::sync::Mutex;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, WebviewWindowBuilder,
};

pub(crate) fn emit_to_main(
    app: &AppHandle,
    event: &'static str,
    payload: impl Serialize + Clone + Send + 'static,
) {
    let handle = app.clone();
    // Resolve the window on the UI thread, where close and destroy events are handled.
    let _ = app.run_on_main_thread(move || {
        if let Some(win) = handle.get_webview_window("main") {
            let _ = win.emit(event, payload);
        }
    });
}

pub(crate) fn show_or_create_main_window(app: &AppHandle) {
    static OPENING: Mutex<()> = Mutex::new(());
    let app = app.clone();
    // WebView2 window creation must run outside the synchronous tray callback.
    tauri::async_runtime::spawn_blocking(move || {
        let Ok(_opening) = OPENING.try_lock() else {
            return;
        };
        if let Err(err) = open_main_window(&app) {
            eprintln!("SaveDock penceresi açılamadı: {err}");
        }
    });
}

fn open_main_window(app: &AppHandle) -> tauri::Result<()> {
    if let Some(win) = app.get_webview_window("main") {
        win.show()?;
        win.unminimize()?;
        return win.set_focus();
    } else if let Some(config) = app
        .config()
        .app
        .windows
        .iter()
        .find(|win| win.label == "main")
    {
        WebviewWindowBuilder::from_config(app, config)?
            .build()?
            .set_focus()?;
    }
    Ok(())
}

pub fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open_item = MenuItem::with_id(app, "open", "SaveDock'u Aç", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Çıkış", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &quit_item])?;

    let mut tray = TrayIconBuilder::new()
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("SaveDock (Arka planda hazır)")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_or_create_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_or_create_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;

    Ok(())
}
