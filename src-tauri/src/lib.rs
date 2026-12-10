mod clipboard;
mod router;
mod runner;
mod tray;
mod updater;

use clipboard::{
    get_clipboard_watcher, set_clipboard_watcher, spawn_clipboard_listener,
    take_pending_clipboard_url, ClipboardWatcherState,
};
use runner::{
    cancel_download, clear_finished_tasks, enqueue_download, get_queue, open_download_folder,
    retry_download, DownloadManager,
};
use tauri::RunEvent;
use updater::{check_engines, update_core_engines};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cb_state = ClipboardWatcherState::new();
    let cb_listener_state = cb_state.clone();

    let app = tauri::Builder::default()
        .manage(DownloadManager::new(3))
        .manage(cb_state)
        .setup(move |app| {
            tray::setup_tray(app.handle())?;
            spawn_clipboard_listener(app.handle().clone(), cb_listener_state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            enqueue_download,
            retry_download,
            cancel_download,
            get_queue,
            clear_finished_tasks,
            open_download_folder,
            check_engines,
            update_core_engines,
            get_clipboard_watcher,
            set_clipboard_watcher,
            take_pending_clipboard_url,
        ])
        .build(tauri::generate_context!())
        .expect("SaveDock başlatılamadı");

    app.run(|_app_handle, event| {
        if let RunEvent::ExitRequested { code, api, .. } = event {
            if code.is_none() {
                api.prevent_exit();
            }
        }
    });
}
