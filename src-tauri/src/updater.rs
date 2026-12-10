#[cfg(windows)]
use futures_util::StreamExt;
#[cfg(windows)]
use serde::Deserialize;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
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
    Ok(dir)
}

pub fn resolve_binary(app: &AppHandle, base_name: &str) -> PathBuf {
    binary_in(bin_dir(app).ok().as_deref(), base_name)
}

pub(crate) fn binary_in(dir: Option<&Path>, base_name: &str) -> PathBuf {
    let exe_name = if cfg!(target_os = "windows") {
        format!("{}.exe", base_name)
    } else {
        base_name.to_string()
    };

    if let Some(dir) = dir {
        let local = dir.join(&exe_name);
        if local.is_file() {
            return local;
        }
    }
    PathBuf::from(exe_name)
}

async fn probe_version(bin: &Path, flag: &str) -> Option<String> {
    let mut cmd = Command::new(bin);
    cmd.arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut process = crate::runner::EngineProcess::spawn(cmd).await.ok()?;
    let out = process
        .output(Duration::from_secs(12), 64 * 1024)
        .await
        .ok()?;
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
    let dir = dest.parent().ok_or("Motor klasörü bulunamadı.")?;
    let (temp, tmp_path) = tempfile::Builder::new()
        .suffix(".tmp")
        .tempfile_in(dir)
        .map_err(|e| format!("Geçici dosya açılamadı: {e}"))?
        .into_parts();
    let mut file = fs::File::from_std(temp);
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
    install_engine(tmp_path, dest, total)
        .map_err(|e| format!("{engine} dosyası değiştirilemedi: {e}"))
}

#[cfg(windows)]
fn install_engine(
    temp: tempfile::TempPath,
    dest: &Path,
    expected: Option<u64>,
) -> std::io::Result<()> {
    use std::io::{self, Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(&temp)?;
    let size = file.metadata()?.len();
    let mut header = [0; 64];
    file.read_exact(&mut header)?;
    let offset = u32::from_le_bytes(header[60..64].try_into().expect("four-byte PE offset"));
    file.seek(SeekFrom::Start(offset.into()))?;
    let mut signature = [0; 4];
    file.read_exact(&mut signature)?;
    if expected.is_some_and(|n| n != size) || &header[..2] != b"MZ" || &signature != b"PE\0\0" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Motor dosyası eksik veya geçersiz.",
        ));
    }
    drop(file);
    temp.persist(dest)?;
    Ok(())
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
    fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("bin klasörü oluşturulamadı: {e}"))?;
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

#[cfg(all(windows, test))]
mod tests {
    use super::*;

    #[test]
    fn empty_partial_or_non_executable_updates_preserve_the_installed_engine() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("engine.exe");
        std::fs::write(&dest, b"old engine").unwrap();
        let mut header = [0; 68];
        header[..2].copy_from_slice(b"MZ");
        header[60] = 64;
        header[64..].copy_from_slice(b"PE\0\0");
        for (bytes, expected, valid) in [
            (&[][..], None, false),
            (&[b'x'; 68][..], None, false),
            (&header[..64], None, false),
            (&header[..], Some(100), false),
            (&header[..], Some(68), true),
        ] {
            let temp = tempfile::NamedTempFile::new_in(dir.path())
                .unwrap()
                .into_temp_path();
            std::fs::write(&temp, bytes).unwrap();
            assert_eq!(install_engine(temp, &dest, expected).is_ok(), valid);
            assert_eq!(
                std::fs::read(&dest).unwrap(),
                if valid { bytes } else { b"old engine" }
            );
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}
