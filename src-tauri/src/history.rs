use crate::router::QualityMode;
use crate::tray::emit_to_main;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, State};
use uuid::Uuid;

const HISTORY_LIMIT: usize = 200;
const HISTORY_CHANGED: &str = "download-history-changed";

#[derive(Deserialize, Serialize)]
pub struct HistoryItem {
    id: String,
    url: String,
    platform_label: String,
    quality: QualityMode,
    target_dir: String,
    completed_at: u64,
}

impl HistoryItem {
    pub(crate) fn new(
        url: String,
        platform_label: String,
        quality: QualityMode,
        target_dir: String,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            url,
            platform_label,
            quality,
            target_dir,
            completed_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        }
    }
}

pub struct HistoryStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl HistoryStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            lock: Mutex::new(()),
        }
    }

    fn read(&self) -> io::Result<Vec<HistoryItem>> {
        let mut items: Vec<HistoryItem> = match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        order_and_limit(&mut items);
        Ok(items)
    }

    fn snapshot(&self) -> io::Result<Vec<HistoryItem>> {
        let _guard = self.lock.lock().expect("download history lock poisoned");
        self.read()
    }

    fn append(&self, item: HistoryItem) -> io::Result<()> {
        self.update(|items| {
            items.insert(0, item);
            true
        })
        .map(|_| ())
    }

    fn remove(&self, id: &str) -> io::Result<bool> {
        self.update(|items| {
            let before = items.len();
            items.retain(|item| item.id != id);
            items.len() != before
        })
    }

    fn clear(&self) -> io::Result<bool> {
        self.update(|items| {
            let had_items = !items.is_empty();
            items.clear();
            had_items
        })
    }

    fn update(&self, change: impl FnOnce(&mut Vec<HistoryItem>) -> bool) -> io::Result<bool> {
        let _guard = self.lock.lock().expect("download history lock poisoned");
        let mut items = self.read()?;
        if !change(&mut items) {
            return Ok(false);
        }
        order_and_limit(&mut items);
        self.write(&items)?;
        Ok(true)
    }

    fn write(&self, items: &[HistoryItem]) -> io::Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Geçmiş klasörü bulunamadı."))?;
        fs::create_dir_all(dir)?;
        let bytes = serde_json::to_vec_pretty(items)?;
        let temp_path = dir.join(format!("history-{}.tmp", Uuid::new_v4()));
        let mut file = File::create_new(&temp_path)?;
        let written = file.write_all(&bytes).and_then(|()| file.sync_all());
        drop(file);
        let result = written.and_then(|()| fs::rename(&temp_path, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }
}

fn order_and_limit(items: &mut Vec<HistoryItem>) {
    // Keep last-inserted entries first when downloads finish in the same second.
    items.sort_by_key(|item| Reverse(item.completed_at));
    items.truncate(HISTORY_LIMIT);
}

pub(crate) fn record_completed(app: &AppHandle, item: HistoryItem) {
    match app.state::<HistoryStore>().append(item) {
        Ok(()) => emit_to_main(app, HISTORY_CHANGED, ()),
        Err(error) => {
            let message = format!("İndirme geçmişe kaydedilemedi: {error}");
            eprintln!("{message}");
            emit_to_main(app, "download-history-error", message);
        }
    }
}

#[tauri::command]
pub async fn get_history(state: State<'_, HistoryStore>) -> Result<Vec<HistoryItem>, String> {
    state
        .snapshot()
        .map_err(|error| format!("İndirme geçmişi okunamadı: {error}"))
}

#[tauri::command]
pub async fn remove_history_item(
    app: AppHandle,
    state: State<'_, HistoryStore>,
    id: String,
) -> Result<(), String> {
    let changed = state
        .remove(&id)
        .map_err(|error| format!("Geçmiş kaydı silinemedi: {error}"))?;
    if changed {
        emit_to_main(&app, HISTORY_CHANGED, ());
    }
    Ok(())
}

#[tauri::command]
pub async fn clear_history(app: AppHandle, state: State<'_, HistoryStore>) -> Result<(), String> {
    let changed = state
        .clear()
        .map_err(|error| format!("İndirme geçmişi temizlenemedi: {error}"))?;
    if changed {
        emit_to_main(&app, HISTORY_CHANGED, ());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: usize, completed_at: u64) -> HistoryItem {
        HistoryItem {
            id: id.to_string(),
            url: format!("https://example.com/{id}"),
            platform_label: "Genel".into(),
            quality: QualityMode::SourceMax,
            target_dir: "downloads".into(),
            completed_at,
        }
    }

    #[test]
    fn persisted_history_keeps_the_latest_records_and_supports_deletion() {
        let dir = std::env::temp_dir().join(format!("savedock-history-{}", Uuid::new_v4()));
        let path = dir.join("history.json");
        let store = HistoryStore::new(path.clone());
        assert!(store.snapshot().unwrap().is_empty());

        let initial: Vec<_> = (0..HISTORY_LIMIT).map(|i| item(i, i as u64)).collect();
        store.write(&initial).unwrap();
        store.append(item(200, 200)).unwrap();
        store.append(item(201, 200)).unwrap();

        let reopened = HistoryStore::new(path.clone());
        let saved: Vec<HistoryItem> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.len(), HISTORY_LIMIT);
        assert_eq!(saved[0].id, "201");
        assert_eq!(saved[1].id, "200");
        assert_eq!(saved.last().unwrap().id, "2");
        assert!(saved
            .windows(2)
            .all(|pair| pair[0].completed_at >= pair[1].completed_at));

        assert!(reopened.remove("201").unwrap());
        assert!(!reopened.remove("201").unwrap());
        assert_eq!(store.snapshot().unwrap()[0].id, "200");
        assert!(reopened.clear().unwrap());
        assert!(store.snapshot().unwrap().is_empty());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
