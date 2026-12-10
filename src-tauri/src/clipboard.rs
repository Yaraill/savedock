use crate::router::{classify_url, Platform};
use arboard::Clipboard;
use clipboard_master::{CallbackResult, ClipboardHandler, Master};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

pub struct ClipboardWatcherState {
    pub enabled: Arc<AtomicBool>,
}

impl ClipboardWatcherState {
    pub fn new() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct ClipboardLinkEvent {
    pub url: String,
    pub platform: Platform,
}

struct Handler {
    app: AppHandle,
    enabled: Arc<AtomicBool>,
    last_url: Option<String>,
}

impl ClipboardHandler for Handler {
    fn on_clipboard_change(&mut self) -> CallbackResult {
        if !self.enabled.load(Ordering::Relaxed) {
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
        } else if self.last_url.as_deref() != Some(url.as_str()) {
            let url = url.to_string();
            self.last_url = Some(url.clone());
            let _ = self.app.emit(
                "clipboard-link-detected",
                ClipboardLinkEvent { url, platform },
            );
        }

        CallbackResult::Next
    }
}

pub fn spawn_clipboard_listener(app: AppHandle, enabled: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let handler = Handler {
            app,
            enabled,
            last_url: None,
        };
        if let Ok(mut master) = Master::new(handler) {
            let _ = master.run();
        }
    });
}

#[tauri::command]
pub fn get_clipboard_watcher(state: State<'_, ClipboardWatcherState>) -> bool {
    state.enabled.load(Ordering::Relaxed)
}

#[tauri::command]
pub fn set_clipboard_watcher(state: State<'_, ClipboardWatcherState>, enabled: bool) {
    state.enabled.store(enabled, Ordering::Relaxed);
}
