use crate::router::QualityMode;
use crate::tray::emit_to_main;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::fs;
use std::io;
use std::path::PathBuf;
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
}

impl HistoryStore {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn snapshot(&self) -> io::Result<Vec<HistoryItem>> {
        let mut items: Vec<HistoryItem> = match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        order_and_limit(&mut items);
        Ok(items)
    }

    fn append(&self, item: HistoryItem) -> io::Result<()> {
        self.update(|items| {
            let position =
                items.partition_point(|existing| existing.completed_at > item.completed_at);
            items.insert(position, item);
            items.truncate(HISTORY_LIMIT);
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
        // A second tray instance may write the same history. Lock a stable sibling
        // because atomic replacement changes the file behind the history.json path.
        let dir = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("Geçmiş klasörü bulunamadı."))?;
        fs::create_dir_all(dir)?;
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.with_extension("lock"))?;
        lock.lock()?;
        let mut items = self.snapshot()?;
        if !change(&mut items) {
            return Ok(false);
        }
        crate::storage::write_json(&self.path, &items, true)?;
        Ok(true)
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
    fn order_and_limit_match_a_stable_reference_at_the_boundary() {
        for count in [0, 1, 199, 200, 201, 401] {
            for modulus in [1, 7, 409] {
                let stamp = |i: usize| ((i * 73) % modulus) as u64;
                let mut items: Vec<_> = (0..count).map(|i| item(i, stamp(i))).collect();
                let mut expected: Vec<_> = (0..count).collect();
                expected.sort_unstable_by_key(|&i| (Reverse(stamp(i)), i));
                expected.truncate(200);
                for _ in 0..2 {
                    order_and_limit(&mut items);
                    assert!(items
                        .iter()
                        .map(|item| item.id.parse::<usize>().unwrap())
                        .eq(expected.iter().copied()));
                }
            }
        }
    }

    #[test]
    fn concurrent_completions_survive_reopening_and_invalid_json_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let barrier = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for worker in 0..4 {
                let store = HistoryStore::new(path.clone());
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    for i in (worker..16).step_by(4) {
                        store.append(item(i, i as u64)).unwrap();
                    }
                });
            }
        });
        let reopened = HistoryStore::new(path.clone());
        let items = reopened.snapshot().unwrap();
        assert!(items.iter().map(|item| item.completed_at).eq((0..16).rev()));
        fs::write(&path, b"incomplete").unwrap();
        assert!(reopened.append(item(16, 16)).is_err());
        assert_eq!(fs::read(path).unwrap(), b"incomplete");
        assert!(fs::read_dir(dir.path()).unwrap().all(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|ext| ext != "tmp")));
    }

    #[test]
    fn persisted_history_keeps_the_latest_records_and_supports_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let store = HistoryStore::new(path.clone());
        assert!(store.snapshot().unwrap().is_empty());

        let initial: Vec<_> = (0..HISTORY_LIMIT).map(|i| item(i, i as u64)).collect();
        crate::storage::write_json(&path, &initial, true).unwrap();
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
    }
}
