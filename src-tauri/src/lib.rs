mod clipboard;
mod history;
mod metadata;
mod router;
mod runner;
mod settings;
mod storage;
mod tray;
mod updater;

use clipboard::{
    get_clipboard_watcher, set_clipboard_watcher, spawn_clipboard_listener,
    take_pending_clipboard_url, ClipboardWatcherState,
};
use history::{clear_history, get_history, remove_history_item, HistoryStore};
use metadata::fetch_metadata;
use runner::{
    cancel_download, clear_finished_tasks, enqueue_download, get_queue, open_download_folder,
    retry_download, DownloadManager,
};
use settings::{load_settings, save_settings, SettingsState};
use tauri::{Manager, RunEvent};
use updater::{check_engines, update_core_engines};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let cb_state = ClipboardWatcherState::new();
    let cb_listener_state = cb_state.clone();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(DownloadManager::new(3))
        .manage(cb_state)
        .setup(move |app| {
            let settings = SettingsState::load(app.handle())?;
            cb_listener_state.set_enabled(settings.snapshot().clipboard_on);
            app.manage(settings);
            app.manage(HistoryStore::new(
                app.path().app_local_data_dir()?.join("history.json"),
            ));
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
            load_settings,
            save_settings,
            get_history,
            remove_history_item,
            clear_history,
            fetch_metadata,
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
