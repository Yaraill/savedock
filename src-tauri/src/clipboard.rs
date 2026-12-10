use crate::router::{classify_url, Platform};
use crate::settings::SettingsState;
use crate::tray;
use arboard::Clipboard;
use clipboard_master::{CallbackResult, ClipboardHandler, Master};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

#[derive(Clone)]
pub struct ClipboardWatcherState {
    inner: Arc<Mutex<Watcher>>,
}

#[derive(Default)]
struct Watcher {
    enabled: bool,
    generation: u64,
    pending_url: Option<String>,
}

impl ClipboardWatcherState {
    pub fn new() -> Self {
        Self {
            inner: Arc::default(),
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.generation().is_some()
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        let mut watcher = self.inner.lock().expect("clipboard lock poisoned");
        if enabled != watcher.enabled {
            watcher.enabled = enabled;
            watcher.generation = watcher.generation.wrapping_add(1);
            watcher.pending_url = None;
        }
    }

    fn generation(&self) -> Option<u64> {
        let watcher = self.inner.lock().expect("clipboard lock poisoned");
        watcher.enabled.then_some(watcher.generation)
    }

    fn stage(&self, generation: u64, url: &str) -> bool {
        let mut watcher = self.inner.lock().expect("clipboard lock poisoned");
        if !watcher.enabled || watcher.generation != generation {
            return false;
        }
        watcher.pending_url = Some(url.to_owned());
        true
    }

    fn take_pending(&self) -> Option<String> {
        self.inner
            .lock()
            .expect("clipboard lock poisoned")
            .pending_url
            .take()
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
    last_url: Option<(u64, String)>,
}

impl ClipboardHandler for Handler {
    fn on_clipboard_change(&mut self) -> CallbackResult {
        let Some(generation) = self.state.generation() else {
            self.last_url = None;
            return CallbackResult::Next;
        };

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
            let url = url.to_string();
            let repeated = self
                .last_url
                .replace((generation, url.clone()))
                .is_some_and(|(previous, last)| previous == generation && last == url);
            let state = self.state.clone();
            let app = self.app.clone();
            let _ = self.app.run_on_main_thread(move || {
                let window = app.get_webview_window("main");
                if (repeated && window.is_some()) || !state.stage(generation, &url) {
                    return;
                }
                // A newly created window can exist before React starts listening.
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
    state.take_pending()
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
    settings.update(&state, None, |current| current.clipboard_on = enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_discards_pending_urls_and_callbacks_from_previous_sessions() {
        let state = ClipboardWatcherState::new();
        assert!(state.generation().is_none());
        state.set_enabled(true);
        let first = state.generation().unwrap();
        assert!(state.stage(first, "first"));
        state.set_enabled(false);
        assert!(state.take_pending().is_none());
        assert!(!state.stage(first, "late"));
        state.set_enabled(true);
        let next = state.generation().unwrap();
        assert!(!state.stage(first, "late"));
        assert!(state.stage(next, "second"));
        assert!(state.stage(next, "latest"));
        state.set_enabled(true);
        assert_eq!(state.take_pending().as_deref(), Some("latest"));
        assert!(state.take_pending().is_none());
    }
}
