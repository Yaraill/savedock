use crate::clipboard::ClipboardWatcherState;
use crate::router::QualityMode;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    quality: QualityMode,
    output_dir: String,
    browser_cookies: String,
    cookies_file: String,
    pub(crate) clipboard_on: bool,
}

pub struct SettingsState {
    path: PathBuf,
    current: Mutex<CurrentSettings>,
}

#[derive(Default)]
struct CurrentSettings {
    settings: AppSettings,
    last_edit: Option<EditOrder>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct EditOrder {
    session: u64,
    revision: u64,
}

#[derive(Serialize)]
pub struct LoadedSettings {
    #[serde(flatten)]
    settings: AppSettings,
    #[serde(rename = "editSession", skip_serializing_if = "Option::is_none")]
    edit_session: Option<u64>,
}

impl SettingsState {
    pub(crate) fn load(app: &AppHandle) -> tauri::Result<Self> {
        let path = app.path().app_local_data_dir()?.join("settings.json");
        let defaults = AppSettings {
            output_dir: app
                .path()
                .download_dir()
                .map(|dir| dir.join("SaveDock").to_string_lossy().into_owned())
                .unwrap_or_default(),
            ..Default::default()
        };
        let current = match read_settings(&path) {
            Ok(settings) => settings.unwrap_or(defaults),
            Err(error) => {
                eprintln!("SaveDock ayarları okunamadı: {error}");
                defaults
            }
        };
        Ok(Self {
            path,
            current: Mutex::new(CurrentSettings {
                settings: current,
                last_edit: None,
            }),
        })
    }

    pub(crate) fn snapshot(&self) -> AppSettings {
        self.current
            .lock()
            .expect("settings lock poisoned")
            .settings
            .clone()
    }

    pub(crate) fn update(
        &self,
        clipboard: &ClipboardWatcherState,
        edit: Option<EditOrder>,
        change: impl FnOnce(&mut AppSettings),
    ) -> Result<(), String> {
        let mut current = self.current.lock().expect("settings lock poisoned");
        if let Some(order) = edit {
            if current.last_edit >= Some(order) {
                return Ok(());
            }
            current.last_edit = Some(order);
        }
        let mut next = current.settings.clone();
        change(&mut next);
        if next != current.settings {
            crate::storage::write_json(&self.path, &next, false)
                .map_err(|error| format!("Ayarlar kaydedilemedi: {error}"))?;
            clipboard.set_enabled(next.clipboard_on);
            current.settings = next;
        }
        Ok(())
    }
}

fn read_settings(path: &Path) -> io::Result<Option<AppSettings>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[tauri::command]
pub fn load_settings(state: State<'_, SettingsState>, for_editing: Option<bool>) -> LoadedSettings {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
    LoadedSettings {
        edit_session: for_editing
            .unwrap_or(false)
            .then(|| NEXT_SESSION.fetch_add(1, Ordering::Relaxed)),
        settings: state.snapshot(),
    }
}

#[tauri::command]
pub fn save_settings(
    settings: AppSettings,
    edit: Option<EditOrder>,
    state: State<'_, SettingsState>,
    clipboard: State<'_, ClipboardWatcherState>,
) -> Result<(), String> {
    state.update(&clipboard, edit, |current| *current = settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reordered_saves_from_current_and_destroyed_windows_keep_the_latest_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let state = SettingsState {
            path: path.clone(),
            current: Mutex::default(),
        };
        let clipboard = ClipboardWatcherState::new();
        for (session, revision, enabled) in [
            (1, 2, true),
            (1, 1, false),
            (2, 1, false),
            (1, 3, true),
            (2, 1, true),
        ] {
            state
                .update(
                    &clipboard,
                    Some(EditOrder { session, revision }),
                    |settings| settings.clipboard_on = enabled,
                )
                .unwrap();
            let expected = session == 1 && revision <= 2;
            assert_eq!(clipboard.is_enabled(), expected);
            assert_eq!(
                read_settings(&path).unwrap().unwrap().clipboard_on,
                expected
            );
        }
        let saved = state.snapshot();
        let original = serde_json::to_value(&saved).unwrap();
        assert_eq!(
            serde_json::to_value(LoadedSettings {
                settings: saved,
                edit_session: None
            })
            .unwrap(),
            original
        );
    }

    #[test]
    fn a_failed_save_preserves_current_settings_and_watcher_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("not-a-directory");
        fs::write(&path, b"original").unwrap();
        let state = SettingsState {
            path: path.join("settings.json"),
            current: Mutex::default(),
        };
        let clipboard = ClipboardWatcherState::new();
        assert!(state
            .update(&clipboard, None, |settings| settings.clipboard_on = true)
            .is_err());
        assert_eq!(state.snapshot(), AppSettings::default());
        assert!(!clipboard.is_enabled());
        assert_eq!(fs::read(path).unwrap(), b"original");
    }

    #[test]
    fn settings_survive_reopening_and_replace_the_previous_file() {
        let dir = std::env::temp_dir().join(format!("savedock-settings-{}", uuid::Uuid::new_v4()));
        let path = dir.join("settings.json");
        assert_eq!(read_settings(&path).unwrap(), None);
        let state = SettingsState {
            path: path.clone(),
            current: Mutex::default(),
        };
        let clipboard = ClipboardWatcherState::new();
        let mut expected = AppSettings {
            quality: QualityMode::AudioOnly,
            output_dir: r"C:\İndirilenler".into(),
            browser_cookies: "firefox".into(),
            cookies_file: r"C:\Çerez Dosyaları\cookies.txt".into(),
            clipboard_on: true,
        };
        state
            .update(&clipboard, None, |settings| *settings = expected.clone())
            .unwrap();
        assert!(clipboard.is_enabled());
        assert_eq!(read_settings(&path).unwrap().as_ref(), Some(&expected));

        state
            .update(&clipboard, None, |settings| settings.clipboard_on = false)
            .unwrap();
        expected.clipboard_on = false;
        assert!(!clipboard.is_enabled());
        assert_eq!(read_settings(&path).unwrap(), Some(expected));
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
