#[cfg(windows)]
mod windows_job;

use crate::history::{record_completed, HistoryItem};
use crate::router::{build_command, DownloadRequest, EngineCommand, Platform, QualityMode};
use crate::tray::emit_to_main;
use crate::updater::resolve_binary;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, State};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{oneshot, Semaphore};
use uuid::Uuid;
#[cfg(windows)]
use windows_job::WindowsJob;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

#[derive(Clone)]
pub struct DownloadManager {
    semaphore: Arc<Semaphore>,
    queue: Arc<Mutex<Vec<QueueEntry>>>,
}

impl DownloadManager {
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            semaphore: Arc::new(Semaphore::new(max_concurrent)),
            queue: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn publish(&self, app: &AppHandle, task_id: &str, status: TaskStatus, line: &str) {
        let (progress, completed) = {
            let mut queue = self.queue.lock().expect("download queue lock poisoned");
            let Some(entry) = queue.iter_mut().find(|entry| entry.item.task_id == task_id) else {
                return;
            };
            if !entry.item.update(status, line) {
                return;
            }
            let completed = (status == TaskStatus::Done).then(|| {
                HistoryItem::new(
                    entry.item.url.clone(),
                    entry.item.platform_label.into(),
                    entry.item.quality,
                    entry.item.target_dir.to_string_lossy().into_owned(),
                )
            });
            if status.is_finished() {
                entry.cancel = None;
            }
            (entry.item.progress(), completed)
        };
        if let Some(item) = completed {
            record_completed(app, item);
        }
        emit_to_main(app, "download-progress", progress);
    }

    fn remove_finished(&self) -> bool {
        let mut queue = self.queue.lock().expect("download queue lock poisoned");
        let previous_count = queue.len();
        queue.retain(|entry| !entry.item.status.is_finished());
        previous_count != queue.len()
    }

    fn retry(
        &self,
        task_id: &str,
        options: RetryOptions,
        local_ffmpeg: Option<&Path>,
        cancel: oneshot::Sender<()>,
    ) -> Result<(EngineCommand, ProgressPayload), String> {
        let mut request = {
            let mut queue = self.queue.lock().expect("download queue lock poisoned");
            failed_task(&mut queue, task_id)?.request.clone()
        };
        request.output_dir = options.output_dir;
        request.browser_cookies = options.browser_cookies;
        request.cookies_file = options.cookies_file;
        let engine = build_command(&request, local_ffmpeg)?;

        let mut queue = self.queue.lock().expect("download queue lock poisoned");
        let entry = failed_task(&mut queue, task_id)?;
        entry
            .item
            .update(TaskStatus::Queued, "Yeniden kuyruğa eklendi...");
        entry.item.target_dir = engine.target_dir.clone();
        entry.cancel = Some(cancel);
        Ok((engine, entry.item.progress()))
    }
}

fn failed_task<'a>(
    queue: &'a mut [QueueEntry],
    task_id: &str,
) -> Result<&'a mut QueueEntry, String> {
    let entry = queue
        .iter_mut()
        .find(|entry| entry.item.task_id == task_id)
        .ok_or_else(|| "İndirme kaydı bulunamadı.".to_string())?;
    if entry.item.status != TaskStatus::Error {
        return Err("Yalnızca hata veren indirmeler tekrar denenebilir.".into());
    }
    Ok(entry)
}

struct QueueEntry {
    item: QueueItem,
    request: DownloadRequest,
    cancel: Option<oneshot::Sender<()>>,
}

#[derive(Deserialize)]
pub struct RetryOptions {
    output_dir: String,
    browser_cookies: Option<String>,
    cookies_file: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Queued,
    Running,
    Done,
    Cancelled,
    Error,
}

impl TaskStatus {
    fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Cancelled | Self::Error)
    }
}

#[derive(Clone, Serialize)]
pub struct QueueItem {
    task_id: String,
    url: String,
    platform_label: &'static str,
    quality: QualityMode,
    status: TaskStatus,
    percent: u8,
    last_line: String,
    target_dir: PathBuf,
}

impl QueueItem {
    fn update(&mut self, status: TaskStatus, line: &str) -> bool {
        use TaskStatus::*;
        if !matches!(
            (self.status, status),
            (Queued, Running | Cancelled | Error)
                | (Running, Running | Done | Cancelled | Error)
                | (Error, Queued)
        ) {
            return false;
        }
        self.status = status;
        self.last_line.clear();
        self.last_line.push_str(line);
        match status {
            TaskStatus::Queued => self.percent = 0,
            TaskStatus::Done => self.percent = 100,
            TaskStatus::Running => {
                if let Some(percent) = parse_percent(line) {
                    self.percent = self.percent.max(percent);
                }
            }
            _ => {}
        }
        true
    }

    fn progress(&self) -> ProgressPayload {
        ProgressPayload {
            task_id: self.task_id.clone(),
            status: self.status,
            percent: self.percent,
            line: self.last_line.clone(),
        }
    }
}

fn parse_percent(line: &str) -> Option<u8> {
    let parse_token = |token: &str| {
        let (number, suffix) = token.split_once('%')?;
        if !number.bytes().all(|c| c.is_ascii_digit() || c == b'.')
            || suffix.starts_with(|c: char| c == '%' || c.is_ascii_alphanumeric())
        {
            return None;
        }
        let value = number.parse::<f64>().ok()?;
        (0.0..=100.0)
            .contains(&value)
            .then_some(value.round() as u8)
    };
    let line = line.trim_start();
    if let Some(body) = line.strip_prefix("[download]") {
        // yt-dlp also logs filenames here, which can contain arbitrary percentages.
        return parse_token(body.split_whitespace().next()?);
    }
    line.split_whitespace().find_map(parse_token)
}

#[derive(Clone, Serialize)]
struct ProgressPayload {
    task_id: String,
    status: TaskStatus,
    percent: u8,
    line: String,
}

#[tauri::command]
pub fn get_queue(state: State<'_, DownloadManager>) -> Vec<QueueItem> {
    state
        .queue
        .lock()
        .expect("download queue lock poisoned")
        .iter()
        .rev()
        .map(|entry| entry.item.clone())
        .collect()
}

#[tauri::command]
pub fn clear_finished_tasks(app: AppHandle, state: State<'_, DownloadManager>) {
    if state.remove_finished() {
        emit_to_main(&app, "download-queue-cleared", ());
    }
}

#[tauri::command]
pub async fn enqueue_download(
    app: AppHandle,
    state: State<'_, DownloadManager>,
    req: DownloadRequest,
    client_task_id: Option<String>,
) -> Result<String, String> {
    let ffmpeg_path = resolve_binary(&app, "ffmpeg");
    let engine_cmd = build_command(&req, Some(&ffmpeg_path))?;
    let task_id = match client_task_id {
        Some(id) => Uuid::parse_str(&id).map_err(|_| "Geçersiz indirme kimliği.".to_string())?,
        None => Uuid::new_v4(),
    }
    .to_string();

    let (cancel_tx, cancel_rx) = oneshot::channel();
    let progress = {
        let mut queue = state.queue.lock().expect("download queue lock poisoned");
        if queue.iter().any(|entry| entry.item.task_id == task_id) {
            return Err("Bu indirme kimliği zaten kullanılıyor.".into());
        }
        let entry = QueueEntry {
            item: QueueItem {
                task_id: task_id.clone(),
                url: req.url.trim().into(),
                platform_label: engine_cmd.platform.label(),
                quality: req.quality,
                status: TaskStatus::Queued,
                percent: 0,
                last_line: "Kuyruğa eklendi...".into(),
                target_dir: engine_cmd.target_dir.clone(),
            },
            request: req,
            cancel: Some(cancel_tx),
        };
        let progress = entry.item.progress();
        queue.push(entry);
        progress
    };
    spawn_download(app, state.inner().clone(), engine_cmd, progress, cancel_rx);
    Ok(task_id)
}

#[tauri::command]
pub async fn retry_download(
    app: AppHandle,
    state: State<'_, DownloadManager>,
    task_id: String,
    options: RetryOptions,
) -> Result<(), String> {
    let ffmpeg_path = resolve_binary(&app, "ffmpeg");
    let (cancel_tx, cancel_rx) = oneshot::channel();
    let (engine, progress) = state.retry(&task_id, options, Some(&ffmpeg_path), cancel_tx)?;
    spawn_download(app, state.inner().clone(), engine, progress, cancel_rx);
    Ok(())
}

fn spawn_download(
    app: AppHandle,
    manager: DownloadManager,
    engine: EngineCommand,
    progress: ProgressPayload,
    mut cancel_rx: oneshot::Receiver<()>,
) {
    let worker_id = progress.task_id.clone();
    emit_to_main(&app, "download-progress", progress);

    tauri::async_runtime::spawn(async move {
        let binary_path = resolve_binary(&app, engine.binary);
        let (status, line) = tokio::select! {
            biased;
            _ = &mut cancel_rx => cancelled(),
            permit = manager.semaphore.acquire() => match permit {
                Ok(_permit) => {
                    manager.publish(&app, &worker_id, TaskStatus::Running, "Motor başlatılıyor...");
                    run_download(&binary_path, engine, &mut cancel_rx, |line| {
                        manager.publish(&app, &worker_id, TaskStatus::Running, line);
                    }).await
                }
                Err(e) => (TaskStatus::Error, format!("İndirme kuyruğu kapalı: {e}")),
            },
        };
        manager.publish(&app, &worker_id, status, &line);
    });
}

fn cancelled() -> (TaskStatus, String) {
    (
        TaskStatus::Cancelled,
        "Kullanıcı tarafından iptal edildi.".into(),
    )
}

fn is_auth_error(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.contains("401 unauthorized")
        || line.contains("401: unauthorized")
        || line.contains("401 client error: unauthorized")
        || line.contains("login required")
}

fn download_error(
    status: ExitStatus,
    stderr: String,
    auth_error: Option<String>,
    platform: &Platform,
) -> String {
    let Some(mut message) = auth_error else {
        return if stderr.is_empty() {
            format!("Motor başarısız oldu ({status}).")
        } else {
            stderr
        };
    };
    if !stderr.is_empty() && message != stderr {
        message.push('\n');
        message.push_str(&stderr);
    }
    let hint = match platform {
        Platform::InstagramReel | Platform::InstagramMedia => "Instagram oturum çerezi gerekiyor.",
        _ => "Oturum çerezi gerekiyor.",
    };
    message.push('\n');
    message.push_str(hint);
    message.push_str(" Kesit / Çerez / Klasör bölümünden Firefox veya cookies.txt seçin.");
    message
}

pub(crate) struct EngineProcess {
    pub(crate) child: Child,
    #[cfg(windows)]
    job: Option<WindowsJob>,
}

async fn read_bounded(pipe: impl AsyncRead + Unpin, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.take(limit as u64 + 1).read_to_end(&mut bytes).await?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Motor çıktısı boyut sınırını aştı.",
        ));
    }
    Ok(bytes)
}

impl EngineProcess {
    pub(crate) async fn spawn(mut cmd: Command) -> io::Result<Self> {
        cmd.kill_on_drop(true);
        #[cfg(windows)]
        let job = {
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
            WindowsJob::new()?
        };
        let child = cmd.spawn()?;
        #[cfg(windows)]
        let child = {
            let mut child = child;
            if let Err(error) = job.attach_and_resume(&child) {
                let _ = child.kill().await;
                return Err(error);
            }
            child
        };
        Ok(Self {
            child,
            #[cfg(windows)]
            job: Some(job),
        })
    }

    pub(crate) async fn terminate(&mut self) -> io::Result<()> {
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            let terminated = job.terminate();
            drop(job); // Closing the handle also terminates any remaining job members.
            if terminated.is_ok() && self.child.wait().await.is_ok() {
                return Ok(());
            }
        }
        self.child.kill().await
    }

    pub(crate) async fn output(
        &mut self,
        deadline: Duration,
        stdout_limit: usize,
    ) -> io::Result<Output> {
        let stdout = self.child.stdout.take().expect("stdout piped");
        let stderr = self.child.stderr.take().expect("stderr piped");
        let result = tokio::time::timeout(deadline, async {
            let (status, stdout, stderr) = tokio::try_join!(
                self.child.wait(),
                read_bounded(stdout, stdout_limit),
                read_bounded(stderr, 1024 * 1024),
            )?;
            Ok(Output {
                status,
                stdout,
                stderr,
            })
        })
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
        if result.is_err() {
            self.terminate().await?;
        }
        result
    }
}

async fn run_download(
    binary_path: &Path,
    engine: EngineCommand,
    cancel_rx: &mut oneshot::Receiver<()>,
    mut on_line: impl FnMut(&str),
) -> (TaskStatus, String) {
    let mut cmd = Command::new(binary_path);
    cmd.args(engine.args)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut process = match EngineProcess::spawn(cmd).await {
        Ok(process) => process,
        Err(e) => {
            return (
                TaskStatus::Error,
                format!("Motor başlatılamadı ({}): {e}", engine.binary),
            )
        }
    };

    let mut stdout = BufReader::new(process.child.stdout.take().expect("stdout piped"));
    let mut stderr = BufReader::new(process.child.stderr.take().expect("stderr piped"));

    let drain_and_wait = async {
        let mut stdout_open = true;
        let mut stderr_open = true;
        let mut stdout_line = Vec::new();
        let mut stderr_line = Vec::new();
        let mut last_stderr = String::new();
        let mut auth_error = None;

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
                on_line(line);
                if is_stderr {
                    last_stderr = line.into();
                }
                if is_auth_error(line) {
                    auth_error = Some(line.into());
                }
            }
            bytes.clear();
        }

        process
            .child
            .wait()
            .await
            .map(|status| (status, last_stderr, auth_error))
            .map_err(|e| format!("Süreç hatası: {e}"))
    };

    tokio::select! {
        biased;
        _ = cancel_rx => match process.terminate().await {
            Ok(()) => cancelled(),
            Err(e) => (TaskStatus::Error, format!("Süreç sonlandırılamadı: {e}")),
        },
        result = drain_and_wait => match result {
            Ok((status, _, _)) if status.success() => (TaskStatus::Done, "İndirme tamamlandı.".into()),
            Ok((status, last_stderr, auth_error)) => (
                TaskStatus::Error,
                download_error(status, last_stderr, auth_error, &engine.platform),
            ),
            Err(message) => {
                let _ = process.terminate().await;
                (TaskStatus::Error, message)
            }
        },
    }
}

#[tauri::command]
pub async fn cancel_download(
    state: State<'_, DownloadManager>,
    task_id: String,
) -> Result<(), String> {
    let id = Uuid::parse_str(&task_id)
        .map_err(|_| "Geçersiz indirme kimliği.".to_string())?
        .to_string();
    if let Some(tx) = state
        .queue
        .lock()
        .expect("download queue lock poisoned")
        .iter_mut()
        .find(|entry| entry.item.task_id == id)
        .and_then(|entry| entry.cancel.take())
    {
        let _ = tx.send(());
    }
    Ok(())
}

#[tauri::command]
pub async fn open_download_folder(path: String) -> Result<(), String> {
    if path.is_empty() {
        return Err("Dosya veya klasör yolu boş.".into());
    }
    let path = std::path::absolute(path).map_err(|e| format!("Geçersiz yol: {e}"))?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|e| format!("Dosya veya klasöre erişilemedi: {e}"))?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err("Yol bir dosya veya klasör olmalı.".into());
    }

    folder_opener(&path, metadata.is_file())?
        .spawn()
        .map_err(|e| format!("Klasör açılamadı: {e}"))?;
    Ok(())
}

#[cfg(windows)]
fn folder_opener(path: &Path, is_file: bool) -> Result<Command, String> {
    let explorer =
        std::env::var_os("WINDIR").ok_or_else(|| "Windows dizini bulunamadı.".to_string())?;
    let mut command = Command::new(PathBuf::from(explorer).join("explorer.exe"));
    let path = dunce::simplified(path);
    if is_file {
        // Explorer requires the selected path immediately after the comma.
        if path.to_string_lossy().contains('"') {
            return Err("Dosya yolu çift tırnak içeremez.".into());
        }
        let mut selection = std::ffi::OsString::from("/select,\"");
        selection.push(path);
        selection.push("\"");
        command.raw_arg(selection);
    } else {
        command.arg(path);
    }
    Ok(command)
}

#[cfg(target_os = "macos")]
fn folder_opener(path: &Path, is_file: bool) -> Result<Command, String> {
    let mut command = Command::new("open");
    if is_file {
        command.arg("-R");
    }
    command.arg(path);
    Ok(command)
}

#[cfg(target_os = "linux")]
fn folder_opener(path: &Path, is_file: bool) -> Result<Command, String> {
    let mut command = Command::new("xdg-open");
    command.arg(if is_file {
        path.parent().unwrap_or(path)
    } else {
        path
    });
    Ok(command)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn folder_opener(_path: &Path, _is_file: bool) -> Result<Command, String> {
    Err("Bu platformda klasör açma desteklenmiyor.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> DownloadRequest {
        DownloadRequest {
            url: "https://www.instagram.com/reel/test/".into(),
            quality: QualityMode::CompatibleMp4,
            output_dir: "old downloads".into(),
            browser_cookies: Some("chrome".into()),
            cookies_file: None,
            clip_start: Some("00:01".into()),
            clip_end: Some("00:05".into()),
        }
    }

    fn item(task_id: &str, status: TaskStatus) -> QueueItem {
        QueueItem {
            task_id: task_id.into(),
            url: "https://example.com/video".into(),
            platform_label: "Genel",
            quality: QualityMode::SourceMax,
            status,
            percent: 0,
            last_line: String::new(),
            target_dir: PathBuf::from("Other"),
        }
    }

    #[test]
    fn percent_is_bounded_monotone_and_ignores_malformed_tokens() {
        assert_eq!(
            parse_percent("[download] Destination: an 80% discount.mp4"),
            None
        );
        assert_eq!(parse_percent(&"%".repeat(64 * 1024)), None);
        for bad in [
            "-", "-7%", "5..4%", "1e2%", "NaN%", "100.1%", "101%", "45%%", "10%20", "file%20",
            "name30%",
        ] {
            assert_eq!(parse_percent(bad), None, "{bad}");
            assert_eq!(parse_percent(&format!("{bad} 42.7% 75%")), Some(43));
        }
        for peak in 0..=100 {
            let mut task = item("one", TaskStatus::Queued);
            for next in [0, peak, peak / 2, 0, 100] {
                let previous = task.percent;
                assert!(task.update(TaskStatus::Running, &format!("[download] {next}% of 10MiB")));
                assert_eq!(task.percent, previous.max(next));
            }
        }
    }

    #[test]
    fn queue_transition_matrix_preserves_rejected_snapshots() {
        use TaskStatus::*;
        let statuses = [Queued, Running, Done, Cancelled, Error];
        let successors: [&[TaskStatus]; 5] = [
            &[Running, Error, Cancelled],
            &[Running, Done, Error, Cancelled],
            &[],
            &[],
            &[Queued],
        ];
        for (from, allowed) in statuses.into_iter().zip(successors) {
            for to in statuses {
                let mut task = item("one", from);
                task.percent = 52;
                let before = serde_json::to_value(&task).unwrap();
                assert_eq!(task.update(to, "new line"), allowed.contains(&to));
                if allowed.contains(&to) {
                    assert_eq!(task.status, to);
                    assert_eq!(
                        task.percent,
                        match to {
                            Done => 100,
                            Queued => 0,
                            _ => 52,
                        }
                    );
                } else {
                    assert_eq!(serde_json::to_value(task).unwrap(), before);
                }
            }
        }
    }

    #[test]
    fn progress_snapshot_keeps_percent_until_the_next_update() {
        let mut task = item("one", TaskStatus::Queued);
        task.update(TaskStatus::Running, "[download] 37.5% of 20MiB");
        task.update(TaskStatus::Running, "[Merger] Combining formats");
        let progress = task.progress();
        assert_eq!(progress.status, TaskStatus::Running);
        assert_eq!(progress.percent, 38);
        assert_eq!(progress.line, "[Merger] Combining formats");

        task.update(TaskStatus::Done, "İndirme tamamlandı.");
        let snapshot = serde_json::to_value(task).unwrap();
        assert_eq!(snapshot["status"], "done");
        assert_eq!(snapshot["percent"], 100);
        assert_eq!(snapshot["target_dir"], "Other");
        assert_eq!(snapshot["quality"], "source_max");
    }

    #[test]
    fn clearing_finished_preserves_queued_and_running_tasks() {
        use TaskStatus::*;
        let statuses = [Queued, Running, Done, Cancelled, Error];
        for first in statuses {
            for second in statuses {
                for third in statuses {
                    let manager = DownloadManager::new(1);
                    let mut survivors = Vec::new();
                    for (index, status) in [first, second, third].into_iter().enumerate() {
                        let id = index.to_string();
                        let (cancel, receiver) = oneshot::channel();
                        if matches!(status, Queued | Running) {
                            survivors.push((id.clone(), receiver));
                        }
                        manager.queue.lock().unwrap().push(QueueEntry {
                            item: item(&id, status),
                            request: request(),
                            cancel: Some(cancel),
                        });
                    }
                    assert_eq!(manager.remove_finished(), survivors.len() < 3);
                    assert!(!manager.remove_finished());
                    let mut queue = manager.queue.lock().unwrap();
                    assert_eq!(queue.len(), survivors.len());
                    for (entry, (id, mut receiver)) in queue.iter_mut().zip(survivors) {
                        assert_eq!(entry.item.task_id, id);
                        entry.cancel.take().unwrap().send(()).unwrap();
                        receiver.try_recv().unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn retry_keeps_the_original_media_and_validates_the_current_preferences() {
        let manager = DownloadManager::new(1);
        let request = request();
        let mut failed = item("one", TaskStatus::Error);
        failed.percent = 38;
        failed.url.clone_from(&request.url);
        failed.quality = request.quality;
        manager.queue.lock().unwrap().push(QueueEntry {
            item: failed,
            request,
            cancel: None,
        });

        let preferences = || RetryOptions {
            output_dir: "new downloads".into(),
            browser_cookies: Some("firefox".into()),
            cookies_file: None,
        };
        let mut invalid = preferences();
        invalid.cookies_file = Some(
            std::env::temp_dir()
                .join(Uuid::new_v4().to_string())
                .display()
                .to_string(),
        );
        let error = manager
            .retry("one", invalid, None, oneshot::channel().0)
            .err()
            .unwrap();
        assert_eq!(error, "Belirtilen cookies.txt dosyası bulunamadı.");

        let (cancel, _cancel_rx) = oneshot::channel();
        let (retry_engine, progress) = manager.retry("one", preferences(), None, cancel).unwrap();
        let target_dir =
            std::path::absolute(PathBuf::from("new downloads").join("Instagram")).unwrap();
        let has_args = |name: &str, value: &str| {
            retry_engine
                .args
                .windows(2)
                .any(|pair| pair[0] == name && pair[1] == value)
        };
        assert_eq!(retry_engine.binary, "yt-dlp");
        assert_eq!(retry_engine.target_dir, target_dir);
        assert!(has_args("--", "https://www.instagram.com/reel/test/"));
        assert!(has_args("--merge-output-format", "mp4"));
        assert!(has_args("--download-sections", "*00:01-00:05"));
        assert!(has_args("--cookies-from-browser", "firefox"));
        assert_eq!(progress.task_id, "one");
        assert_eq!(progress.status, TaskStatus::Queued);
        assert_eq!(progress.percent, 0);
        assert_eq!(manager.queue.lock().unwrap()[0].item.target_dir, target_dir);
        assert!(manager
            .retry("one", preferences(), None, oneshot::channel().0)
            .is_err());
    }

    #[test]
    fn auth_hint_keeps_the_original_error_and_stderr() {
        for line in [
            "HTTP Error 401: Unauthorized",
            "401 Unauthorized",
            "LOGIN REQUIRED",
        ] {
            assert!(is_auth_error(line));
            let output = download_error(
                ExitStatus::default(),
                "Motor ayrıntısı".into(),
                Some(line.into()),
                &Platform::InstagramMedia,
            );
            assert!(output.starts_with(line));
            assert!(output.contains("Motor ayrıntısı"));
            assert!(output.contains("Instagram oturum çerezi gerekiyor."));
            assert!(output.contains("Firefox veya cookies.txt"));
        }
        assert!(!is_auth_error("HTTP Error 404: Not Found"));
        assert_eq!(
            download_error(
                ExitStatus::default(),
                "Motor ayrıntısı".into(),
                None,
                &Platform::InstagramMedia
            ),
            "Motor ayrıntısı"
        );
    }

    #[tokio::test]
    async fn captured_output_accepts_the_limit_and_reaps_an_oversized_producer() {
        for count in [0, 7, 8, 9] {
            let input = vec![b'x'; count];
            let output = read_bounded(input.as_slice(), 8).await;
            if count <= 8 {
                assert_eq!(output.unwrap(), input);
            } else {
                assert_eq!(output.unwrap_err().kind(), io::ErrorKind::InvalidData);
            }
        }
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "runner::tests::noisy_engine_fixture",
            "--ignored",
            "--nocapture",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let mut process = EngineProcess::spawn(cmd).await.unwrap();
        let result = process.output(Duration::from_secs(30), 8192).await;
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert!(process.child.try_wait().unwrap().is_some());
    }

    #[tokio::test]
    async fn both_full_pipes_are_drained_and_the_last_error_survives_invalid_utf8() {
        let args = [
            "--exact",
            "runner::tests::noisy_engine_fixture",
            "--ignored",
            "--nocapture",
        ];
        let engine = EngineCommand {
            binary: "fixture",
            args: args.into_iter().map(Into::into).collect(),
            platform: Platform::InstagramMedia,
            target_dir: PathBuf::new(),
        };
        let (_tx, mut rx) = oneshot::channel();
        let (mut stdout, mut stderr) = (0, 0);
        let (status, message) = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            run_download(&std::env::current_exe().unwrap(), engine, &mut rx, |line| {
                stdout += usize::from(line.starts_with("out:"));
                stderr += usize::from(line.starts_with("err:"));
            }),
        )
        .await
        .expect("pipe drain stalled");
        assert_eq!((stdout, stderr), (512, 512));
        assert_eq!(status, TaskStatus::Error);
        assert!(message.contains("login required"));
        assert!(message.contains("last-error"));
    }

    #[test]
    #[ignore = "subprocess for the pipe-drain test"]
    fn noisy_engine_fixture() -> Result<(), &'static str> {
        use std::io::Write;
        let block = "a".repeat(1024);
        for _ in 0..512 {
            println!("out:{block}");
            eprintln!("err:{block}");
        }
        println!("login required");
        std::io::stderr().write_all(b"invalid:\xff\n").unwrap();
        Err("last-error")
    }

    #[tokio::test]
    async fn opening_a_missing_path_returns_an_error() {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        assert!(open_download_folder(path.to_string_lossy().into_owned())
            .await
            .is_err());
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use std::time::Duration;
        use tokio::time::timeout;
        use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };

        const FIXTURE_ARGS: [&str; 4] = [
            "--exact",
            "runner::tests::windows::process_fixture",
            "--ignored",
            "--nocapture",
        ];
        const FIXTURE_MODE: &str = "SAVEDOCK_TEST_PROCESS_FIXTURE";

        #[test]
        #[ignore = "spawned by the process tree test"]
        fn process_fixture() {
            let mode = std::env::var(FIXTURE_MODE).expect("fixture mode");
            if mode == "helper" {
                std::thread::sleep(Duration::from_secs(20));
                return;
            }

            let mut helper = std::process::Command::new(std::env::current_exe().unwrap())
                .args(FIXTURE_ARGS)
                .env(FIXTURE_MODE, "helper")
                .spawn()
                .unwrap();
            println!("helper-pid={}", helper.id());
            if mode == "exit-parent" {
                std::process::exit(0);
            }
            helper.wait().unwrap();
        }

        #[tokio::test]
        async fn cancellation_terminates_helper_even_when_the_parent_has_exited() {
            for mode in ["wait-parent", "exit-parent"] {
                let mut cmd = Command::new(std::env::current_exe().unwrap());
                cmd.args(FIXTURE_ARGS)
                    .env(FIXTURE_MODE, mode)
                    .stdout(Stdio::piped())
                    .kill_on_drop(true);
                let mut process = EngineProcess::spawn(cmd).await.unwrap();
                let mut stdout = BufReader::new(process.child.stdout.take().unwrap()).lines();
                let helper_pid = timeout(Duration::from_secs(5), async {
                    while let Some(line) = stdout.next_line().await.unwrap() {
                        if let Some(pid) = line.strip_prefix("helper-pid=") {
                            return pid.parse::<u32>().unwrap();
                        }
                    }
                    panic!("fixture exited before reporting its helper");
                })
                .await
                .unwrap();

                // SAFETY: a non-null process handle is valid and owned by this test.
                let helper = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, helper_pid) };
                assert!(!helper.is_null());
                let helper = unsafe { OwnedHandle::from_raw_handle(helper) };
                if mode == "exit-parent" {
                    let status = timeout(Duration::from_secs(5), process.child.wait())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(status.success());
                }
                // SAFETY: the handle has synchronize access for both wait calls.
                assert_eq!(
                    unsafe { WaitForSingleObject(helper.as_raw_handle(), 0) },
                    WAIT_TIMEOUT
                );
                timeout(Duration::from_secs(5), process.terminate())
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    unsafe { WaitForSingleObject(helper.as_raw_handle(), 5000) },
                    WAIT_OBJECT_0
                );
            }
        }
    }
}
