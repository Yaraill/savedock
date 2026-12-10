use crate::clipboard::ClipboardWatcherState;
use crate::router::QualityMode;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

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
    current: Mutex<AppSettings>,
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
            current: Mutex::new(current),
        })
    }

    pub(crate) fn snapshot(&self) -> AppSettings {
        self.current.lock().expect("settings lock poisoned").clone()
    }

    pub(crate) fn update(
        &self,
        clipboard: &ClipboardWatcherState,
        change: impl FnOnce(&mut AppSettings),
    ) -> Result<(), String> {
        let mut current = self.current.lock().expect("settings lock poisoned");
        let mut next = current.clone();
        change(&mut next);
        if next != *current {
            write_settings(&self.path, &next)
                .map_err(|error| format!("Ayarlar kaydedilemedi: {error}"))?;
            clipboard.set_enabled(next.clipboard_on);
            *current = next;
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

fn write_settings(path: &Path, settings: &AppSettings) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Ayar klasörü bulunamadı."))?;
    fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(settings)?;
    let temp_path = dir.join(format!("settings-{}.tmp", Uuid::new_v4()));
    let mut file = File::create_new(&temp_path)?;
    let written = file.write_all(&bytes);
    drop(file);

    // Keep the previous settings readable until the new file is fully written.
    let result = written.and_then(|()| fs::rename(&temp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[tauri::command]
pub fn load_settings(state: State<'_, SettingsState>) -> AppSettings {
    state.snapshot()
}

#[tauri::command]
pub fn save_settings(
    settings: AppSettings,
    state: State<'_, SettingsState>,
    clipboard: State<'_, ClipboardWatcherState>,
) -> Result<(), String> {
    state.update(&clipboard, |current| *current = settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_reopening_and_replace_the_previous_file() {
        let dir = std::env::temp_dir().join(format!("savedock-settings-{}", Uuid::new_v4()));
        let path = dir.join("settings.json");
        assert_eq!(read_settings(&path).unwrap(), None);
        let state = SettingsState {
            path: path.clone(),
            current: Mutex::new(AppSettings::default()),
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
            .update(&clipboard, |settings| *settings = expected.clone())
            .unwrap();
        assert!(clipboard.is_enabled());
        assert_eq!(read_settings(&path).unwrap().as_ref(), Some(&expected));

        state
            .update(&clipboard, |settings| settings.clipboard_on = false)
            .unwrap();
        expected.clipboard_on = false;
        assert!(!clipboard.is_enabled());
        assert_eq!(read_settings(&path).unwrap(), Some(expected));
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
