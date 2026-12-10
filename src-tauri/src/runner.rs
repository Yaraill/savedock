use crate::router::{build_command, DownloadRequest, EngineCommand};
use crate::updater::resolve_binary;
use serde::Serialize;
use std::collections::{hash_map::Entry, HashMap};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{oneshot, Mutex, Semaphore};
use uuid::Uuid;

type CancelTokens = Mutex<HashMap<Uuid, Option<oneshot::Sender<()>>>>;

pub struct DownloadManager {
    semaphore: Arc<Semaphore>,
    cancel_tokens: Arc<CancelTokens>,
}

impl DownloadManager {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            cancel_tokens: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

#[derive(Clone, Serialize)]
struct ProgressPayload<'a> {
    task_id: &'a str,
    status: &'a str,
    line: &'a str,
}

fn emit_progress(app: &AppHandle, task_id: &str, status: &str, line: &str) {
    let _ = app.emit(
        "download-progress",
        ProgressPayload {
            task_id,
            status,
            line,
        },
    );
}

#[tauri::command]
pub async fn enqueue_download(
    app: AppHandle,
    state: State<'_, DownloadManager>,
    req: DownloadRequest,
    client_task_id: Option<String>,
) -> Result<String, String> {
    let ffmpeg_path = resolve_binary(&app, "ffmpeg");
    let local_ffmpeg = ffmpeg_path.is_absolute().then_some(ffmpeg_path.as_path());
    let engine_cmd = build_command(&req, local_ffmpeg)?;
    let binary_path = resolve_binary(&app, engine_cmd.binary);
    let id = match client_task_id {
        Some(id) => Uuid::parse_str(&id).map_err(|_| "Geçersiz indirme kimliği.".to_string())?,
        None => Uuid::new_v4(),
    };
    let task_id = id.to_string();

    let (cancel_tx, mut cancel_rx) = oneshot::channel();
    match state.cancel_tokens.lock().await.entry(id) {
        Entry::Vacant(entry) => entry.insert(Some(cancel_tx)),
        Entry::Occupied(_) => return Err("Bu indirme kimliği zaten kullanılıyor.".into()),
    };

    let sem = Arc::clone(&state.semaphore);
    let tokens = Arc::clone(&state.cancel_tokens);
    let worker_id = task_id.clone();
    emit_progress(&app, &task_id, "queued", "Kuyruğa eklendi...");

    tauri::async_runtime::spawn(async move {
        let result = tokio::select! {
            biased;
            _ = &mut cancel_rx => cancelled(),
            permit = sem.acquire_owned() => match permit {
                Ok(_permit) => {
                    run_download(&app, &worker_id, &binary_path, engine_cmd, &mut cancel_rx).await
                }
                Err(e) => ("error", format!("İndirme kuyruğu kapalı: {e}")),
            },
        };
        tokens.lock().await.remove(&id);
        emit_progress(&app, &worker_id, result.0, &result.1);
    });

    Ok(task_id)
}

fn cancelled() -> (&'static str, String) {
    ("cancelled", "Kullanıcı tarafından iptal edildi.".into())
}

async fn run_download(
    app: &AppHandle,
    task_id: &str,
    binary_path: &Path,
    engine: EngineCommand,
    cancel_rx: &mut oneshot::Receiver<()>,
) -> (&'static str, String) {
    let mut cmd = Command::new(binary_path);
    cmd.args(engine.args)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            return (
                "error",
                format!("Motor başlatılamadı ({}): {e}", engine.binary),
            )
        }
    };

    let mut stdout = BufReader::new(child.stdout.take().expect("stdout piped"));
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr piped"));

    let drain_and_wait = async {
        let mut stdout_open = true;
        let mut stderr_open = true;
        let mut stdout_line = Vec::new();
        let mut stderr_line = Vec::new();
        let mut last_stderr = String::new();

        // read_until retains partial bytes when select polls the other pipe or cancellation.
        while stdout_open || stderr_open {
            let (read, is_stderr) = tokio::select! {
                read = stdout.read_until(b'\n', &mut stdout_line), if stdout_open => (read, false),
                read = stderr.read_until(b'\n', &mut stderr_line), if stderr_open => (read, true),
            };

            let count = read.map_err(|e| format!("Motor çıktısı okunamadı: {e}"))?;
            let (open, bytes) = if is_stderr {
                (&mut stderr_open, &mut stderr_line)
            } else {
                (&mut stdout_open, &mut stdout_line)
            };
            *open = count != 0;
            let decoded = String::from_utf8_lossy(bytes);
            let line = decoded.trim();
            if !line.is_empty() {
                emit_progress(app, task_id, "running", line);
                if is_stderr {
                    last_stderr = line.into();
                }
            }
            bytes.clear();
        }

        child
            .wait()
            .await
            .map(|status| (status, last_stderr))
            .map_err(|e| format!("Süreç hatası: {e}"))
    };

    tokio::select! {
        biased;
        _ = cancel_rx => match child.kill().await {
            Ok(()) => cancelled(),
            Err(e) => ("error", format!("Süreç sonlandırılamadı: {e}")),
        },
        result = drain_and_wait => match result {
            Ok((status, _)) if status.success() => ("done", "İndirme tamamlandı.".into()),
            Ok((status, last_stderr)) => {
                let message = if last_stderr.is_empty() {
                    format!("Motor başarısız oldu ({status}).")
                } else {
                    last_stderr
                };
                ("error", message)
            }
            Err(message) => {
                let _ = child.kill().await;
                ("error", message)
            }
        },
    }
}

#[tauri::command]
pub async fn cancel_download(
    state: State<'_, DownloadManager>,
    task_id: String,
) -> Result<(), String> {
    let id = Uuid::parse_str(&task_id).map_err(|_| "Geçersiz indirme kimliği.".to_string())?;
    if let Some(tx) = state
        .cancel_tokens
        .lock()
        .await
        .get_mut(&id)
        .and_then(Option::take)
    {
        let _ = tx.send(());
    }
    Ok(())
}
