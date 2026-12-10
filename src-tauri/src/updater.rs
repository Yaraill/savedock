#[cfg(windows)]
use futures_util::StreamExt;
#[cfg(windows)]
use serde::Deserialize;
use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};
#[cfg(windows)]
use tokio::fs;
#[cfg(windows)]
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
#[cfg(windows)]
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize)]
pub struct EngineInfo {
    pub name: String,
    pub installed: bool,
    pub version: Option<String>,
    pub path: String,
}

#[cfg(windows)]
#[derive(Clone, Serialize)]
pub struct EngineProgress {
    pub engine: String,
    pub message: String,
    pub percent: Option<u8>,
}

pub fn bin_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Veri dizini alınamadı: {}", e))?
        .join("bin");
    std::fs::create_dir_all(&dir).map_err(|e| format!("bin klasörü oluşturulamadı: {}", e))?;
    Ok(dir)
}

pub fn resolve_binary(app: &AppHandle, base_name: &str) -> PathBuf {
    let exe_name = if cfg!(target_os = "windows") {
        format!("{}.exe", base_name)
    } else {
        base_name.to_string()
    };

    if let Ok(dir) = bin_dir(app) {
        let local = dir.join(&exe_name);
        if local.is_file() {
            return local;
        }
    }
    PathBuf::from(exe_name)
}

async fn probe_version(bin: &Path, flag: &str) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg(flag);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(0x08000000);

    let out = cmd.output().await.ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().next().map(|l| l.trim().to_string())
}

#[tauri::command]
pub async fn check_engines(app: AppHandle) -> Result<Vec<EngineInfo>, String> {
    let targets = [
        ("yt-dlp", "--version"),
        ("gallery-dl", "--version"),
        ("ffmpeg", "-version"),
    ];

    let mut results = Vec::with_capacity(targets.len());
    for (name, flag) in targets {
        let path = resolve_binary(&app, name);
        let version = probe_version(&path, flag).await;
        results.push(EngineInfo {
            name: name.to_string(),
            installed: version.is_some(),
            version,
            path: path.to_string_lossy().into_owned(),
        });
    }
    Ok(results)
}

#[cfg(windows)]
async fn download_atomic(
    app: &AppHandle,
    client: &reqwest::Client,
    engine: &str,
    url: &str,
    dest: &Path,
) -> Result<(), String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("{} indirilemedi: {}", engine, e))?;

    if !resp.status().is_success() {
        return Err(format!("{} HTTP hatası: {}", engine, resp.status()));
    }

    let total = resp.content_length();
    let tmp_path = dest.with_extension("tmp");
    let result = async {
        let mut file = fs::File::create(&tmp_path)
            .await
            .map_err(|e| format!("Geçici dosya açılamadı: {e}"))?;
        let mut downloaded: u64 = 0;
        let mut last_pct: u8 = 0;
        let mut stream = resp.bytes_stream();

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res.map_err(|e| format!("Akış hatası: {e}"))?;
            file.write_all(&chunk)
                .await
                .map_err(|e| format!("Yazma hatası: {e}"))?;
            downloaded += chunk.len() as u64;

            if let Some(t) = total {
                let pct = ((downloaded * 100) / t.max(1)).min(100) as u8;
                if pct >= last_pct.saturating_add(5) || (pct == 100 && last_pct < 100) {
                    last_pct = pct;
                    crate::tray::emit_to_main(
                        app,
                        "engine-update-progress",
                        EngineProgress {
                            engine: engine.into(),
                            message: format!("{engine} indiriliyor..."),
                            percent: Some(pct),
                        },
                    );
                }
            }
        }

        file.flush().await.map_err(|e| e.to_string())?;
        drop(file);
        fs::rename(&tmp_path, dest)
            .await
            .map_err(|e| format!("{engine} dosyası değiştirilemedi: {e}"))
    }
    .await;

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path).await;
    }
    result
}

#[cfg(windows)]
async fn gallery_release_url(client: &reqwest::Client) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Release {
        assets: Vec<Asset>,
    }

    #[derive(Deserialize)]
    struct Asset {
        name: String,
        browser_download_url: String,
    }

    let response = client
        .get("https://codeberg.org/api/v1/repos/mikf/gallery-dl/releases/latest")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| format!("gallery-dl sürümü alınamadı: {e}"))?;
    let body = response.bytes().await.map_err(|e| e.to_string())?;
    let release: Release =
        serde_json::from_slice(&body).map_err(|e| format!("gallery-dl sürümü okunamadı: {e}"))?;
    let asset = if cfg!(target_arch = "x86") {
        "gallery-dl_x86.exe"
    } else {
        "gallery-dl.exe"
    };

    release
        .assets
        .into_iter()
        .find(|item| item.name == asset)
        .map(|item| item.browser_download_url)
        .ok_or_else(|| format!("gallery-dl sürümünde {asset} bulunamadı."))
}

#[cfg(windows)]
#[tauri::command]
pub async fn update_core_engines(app: AppHandle) -> Result<(), String> {
    static UPDATE_LOCK: Mutex<()> = Mutex::const_new(());
    let _update = UPDATE_LOCK
        .try_lock()
        .map_err(|_| "Motor güncellemesi zaten devam ediyor.".to_string())?;
    let dir = bin_dir(&app)?;
    let client = reqwest::Client::new();
    let gallery_url = gallery_release_url(&client).await?;

    download_atomic(
        &app,
        &client,
        "yt-dlp",
        "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe",
        &dir.join("yt-dlp.exe"),
    )
    .await?;

    download_atomic(
        &app,
        &client,
        "gallery-dl",
        &gallery_url,
        &dir.join("gallery-dl.exe"),
    )
    .await
}

#[cfg(not(windows))]
#[tauri::command]
pub async fn update_core_engines() -> Result<(), String> {
    Err("Motor güncellemesi yalnızca Windows'ta destekleniyor.".into())
}
