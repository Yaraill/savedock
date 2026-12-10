use crate::router::{classify_url, Platform};
use crate::settings::SettingsState;
use crate::tray;
use arboard::Clipboard;
use clipboard_master::{CallbackResult, ClipboardHandler, Master};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Clone)]
pub struct ClipboardWatcherState {
    enabled: Arc<AtomicBool>,
    pending_url: Arc<Mutex<Option<String>>>,
}

impl ClipboardWatcherState {
    pub fn new() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            pending_url: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }
}

#[derive(Clone, Serialize)]
pub struct ClipboardLinkEvent {
    pub url: String,
    pub platform: Platform,
}

struct Handler {
    app: AppHandle,
    state: ClipboardWatcherState,
    last_url: Option<String>,
}

impl ClipboardHandler for Handler {
    fn on_clipboard_change(&mut self) -> CallbackResult {
        if !self.state.is_enabled() {
            self.last_url = None;
            return CallbackResult::Next;
        }

        let Ok(mut cb) = Clipboard::new() else {
            return CallbackResult::Next;
        };
        let Ok(text) = cb.get_text() else {
            self.last_url = None;
            return CallbackResult::Next;
        };

        let Ok((url, platform)) = classify_url(&text) else {
            self.last_url = None;
            return CallbackResult::Next;
        };

        if matches!(platform, Platform::Generic) {
            self.last_url = None;
        } else {
            let repeated = self.last_url.as_deref() == Some(url.as_str());
            let url = url.to_string();
            self.last_url = Some(url.clone());
            let pending = Arc::clone(&self.state.pending_url);
            let app = self.app.clone();
            let _ = self.app.run_on_main_thread(move || {
                let window = app.get_webview_window("main");
                if repeated && window.is_some() {
                    return;
                }
                // A newly created window can exist before React starts listening.
                *pending.lock().expect("clipboard lock poisoned") = Some(url.clone());
                if let Some(win) = window {
                    let _ = win.emit(
                        "clipboard-link-detected",
                        ClipboardLinkEvent { url, platform },
                    );
                } else {
                    tray::show_or_create_main_window(&app);
                }
            });
        }

        CallbackResult::Next
    }
}

pub fn spawn_clipboard_listener(app: AppHandle, state: ClipboardWatcherState) {
    std::thread::spawn(move || {
        let handler = Handler {
            app,
            state,
            last_url: None,
        };
        if let Ok(mut master) = Master::new(handler) {
            let _ = master.run();
        }
    });
}

#[tauri::command]
pub fn take_pending_clipboard_url(state: State<'_, ClipboardWatcherState>) -> Option<String> {
    state
        .pending_url
        .lock()
        .expect("clipboard lock poisoned")
        .take()
}

#[tauri::command]
pub fn get_clipboard_watcher(state: State<'_, ClipboardWatcherState>) -> bool {
    state.is_enabled()
}

#[tauri::command]
pub fn set_clipboard_watcher(
    state: State<'_, ClipboardWatcherState>,
    settings: State<'_, SettingsState>,
    enabled: bool,
) -> Result<(), String> {
    settings.update(&state, |current| current.clipboard_on = enabled)
}
