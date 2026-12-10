use crate::router::{add_cookie_args, classify_url, clean_cookie_file};
use crate::runner::EngineProcess;
use crate::updater::resolve_binary;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tauri::AppHandle;
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use url::Url;

const METADATA_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Serialize)]
pub struct MediaMetadata {
    title: String,
    uploader: Option<String>,
    duration_seconds: Option<u64>,
    thumbnail_url: Option<String>,
}

#[derive(Deserialize)]
struct YtDlpMetadata {
    title: String,
    uploader: Option<String>,
    channel: Option<String>,
    duration: Option<serde_json::Value>,
    thumbnail: Option<String>,
}

fn parse_metadata(stdout: &[u8]) -> Result<MediaMetadata, String> {
    let raw: YtDlpMetadata = serde_json::from_slice(stdout)
        .map_err(|error| format!("Önizleme verisi okunamadı: {error}"))?;
    if raw.title.trim().is_empty() {
        return Err("Önizleme başlığı bulunamadı.".into());
    }
    let duration_seconds = raw.duration.and_then(|number| {
        number.as_u64().or_else(|| {
            let seconds = number.as_f64()?;
            // The f64 representation of u64::MAX rounds up to 2^64.
            (seconds.is_finite() && seconds >= 0.0 && seconds < u64::MAX as f64)
                .then_some(seconds as u64)
        })
    });

    Ok(MediaMetadata {
        title: raw.title,
        uploader: raw
            .uploader
            .filter(|name| !name.trim().is_empty())
            .or_else(|| raw.channel.filter(|name| !name.trim().is_empty())),
        duration_seconds,
        thumbnail_url: raw.thumbnail.filter(|value| {
            Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        }),
    })
}

async fn preview_cookie_file(path: Option<&str>) -> io::Result<Option<TempPath>> {
    let Some(path) = clean_cookie_file(path).filter(|path| path.is_file()) else {
        return Ok(None);
    };
    // yt-dlp saves its cookie jar on exit, including in simulation mode.
    let mut source = tokio::fs::File::open(path).await?;
    let (file, path) = tempfile::Builder::new()
        .prefix("savedock-preview-")
        .suffix(".txt")
        .tempfile()?
        .into_parts();
    let mut file = tokio::fs::File::from_std(file);
    tokio::io::copy(&mut source, &mut file).await?;
    file.flush().await?;
    Ok(Some(path))
}

fn preview_command(
    binary: &Path,
    url: &Url,
    cookie_file: Option<&Path>,
    browser_cookies: Option<&str>,
) -> Command {
    let mut args: Vec<OsString> = [
        "--ignore-config",
        "--simulate",
        "--dump-single-json",
        "--no-download",
        "--no-playlist",
        "--playlist-items",
        "1",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    add_cookie_args(&mut args, cookie_file, browser_cookies);
    args.extend(["--".into(), url.as_str().into()]);

    let mut cmd = Command::new(binary);
    cmd.args(args)
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

async fn read_output(
    process: &mut EngineProcess,
    max_wait: Duration,
) -> Result<MediaMetadata, String> {
    let output = process
        .output(max_wait, 16 * 1024 * 1024)
        .await
        .map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                "Önizleme zaman aşımına uğradı.".into()
            } else {
                format!("Önizleme çıktısı okunamadı: {error}")
            }
        })?;
    if output.status.success() {
        return parse_metadata(&output.stdout);
    }
    Err(String::from_utf8_lossy(&output.stderr)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map_or_else(
            || format!("Önizleme alınamadı ({}).", output.status),
            str::to_owned,
        ))
}

#[tauri::command]
pub async fn fetch_metadata(
    app: AppHandle,
    url: String,
    browser_cookies: Option<String>,
    cookies_file: Option<String>,
) -> Result<MediaMetadata, String> {
    let (url, _) = classify_url(&url)?;
    let binary = resolve_binary(&app, "yt-dlp");
    let preview_cookies = preview_cookie_file(cookies_file.as_deref())
        .await
        .map_err(|error| format!("Önizleme çerez dosyası okunamadı: {error}"))?;
    let cmd = preview_command(
        &binary,
        &url,
        preview_cookies.as_deref(),
        browser_cookies.as_deref(),
    );
    let mut process = EngineProcess::spawn(cmd)
        .await
        .map_err(|error| format!("Önizleme motoru başlatılamadı: {error}"))?;
    read_output(&mut process, METADATA_TIMEOUT).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_duration_and_empty_fields_do_not_discard_a_valid_title() {
        for (duration, expected) in [
            ("null", None),
            ("false", None),
            ("[]", None),
            ("{}", None),
            ("\"unknown\"", None),
            ("-0.5", None),
            ("1e20", None),
            ("0.0", Some(0)),
            ("1.999", Some(1)),
            ("18446744073709551615", Some(u64::MAX)),
            ("18446744073709551616", None),
        ] {
            let json = format!(
                r#"{{"title":"T","uploader":" ","channel":" ","duration":{duration},"thumbnail":""}}"#
            );
            let result = parse_metadata(json.as_bytes()).unwrap();
            assert_eq!(result.duration_seconds, expected, "{duration}");
            assert_eq!(result.uploader, None);
            assert_eq!(result.thumbnail_url, None);
        }
        for invalid in [
            b"{".as_slice(),
            b"null",
            b"{}",
            br#"{"title":" "}"#,
            br#"{"title":null}"#,
            &[0xff],
        ] {
            assert!(parse_metadata(invalid).is_err());
        }
    }

    #[test]
    fn metadata_accepts_integer_and_fractional_durations_with_optional_fields() {
        let item = parse_metadata(br#"{"title":"Video","channel":"Kanal","duration":65.9,"thumbnail":"https://example.com/image.jpg"}"#).unwrap();
        assert_eq!(item.title, "Video");
        assert_eq!(item.uploader.as_deref(), Some("Kanal"));
        assert_eq!(item.duration_seconds, Some(65));
        assert_eq!(
            item.thumbnail_url.as_deref(),
            Some("https://example.com/image.jpg")
        );
        let item = parse_metadata(br#"{"title":"Video","uploader":"Hesap","channel":"Kanal","duration":3600,"thumbnail":"file:///private"}"#).unwrap();
        assert_eq!(item.uploader.as_deref(), Some("Hesap"));
        assert_eq!(item.duration_seconds, Some(3600));
        assert_eq!(item.thumbnail_url, None);
        for json in [
            br#"{"title":"Video","duration":-1}"#.as_slice(),
            br#"{"title":"Video","duration":1e25}"#.as_slice(),
            br#"{"title":"Video"}"#.as_slice(),
        ] {
            assert_eq!(parse_metadata(json).unwrap().duration_seconds, None);
        }
    }

    #[tokio::test]
    async fn preview_prefers_the_cookie_file_without_overwriting_it() {
        let source = tempfile::Builder::new()
            .prefix("SaveDock çerez ")
            .tempfile()
            .unwrap()
            .into_temp_path();
        std::fs::write(&source, b"cookie data").unwrap();
        let quoted = format!("  \"{}\"  ", source.display());
        let copy = preview_cookie_file(Some(&quoted)).await.unwrap().unwrap();
        let url = Url::parse("https://example.com/video").unwrap();
        let cmd = preview_command(Path::new("yt-dlp"), &url, Some(&copy), Some("firefox"));
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert!(args.ends_with(&["--".as_ref(), url.as_str().as_ref()]));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--cookies" && pair[1] == copy.as_os_str()));
        assert!(!args.iter().any(|arg| *arg == "--cookies-from-browser"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"cookie data");
        std::fs::write(&copy, b"updated cookie data").unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), b"cookie data");

        let deleted = copy.to_path_buf();
        drop(copy);
        assert!(!deleted.exists());
        let cookie_file = preview_cookie_file(deleted.to_str()).await.unwrap();
        assert!(cookie_file.is_none());
        let cmd = preview_command(
            Path::new("yt-dlp"),
            &url,
            cookie_file.as_deref(),
            Some("firefox"),
        );
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--cookies-from-browser" && pair[1] == "firefox"));
    }

    #[test]
    #[ignore = "started by the metadata timeout test"]
    fn timeout_fixture() {
        std::thread::sleep(Duration::from_secs(20));
    }

    #[tokio::test]
    async fn metadata_timeout_terminates_and_reaps_the_process() {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "metadata::tests::timeout_fixture", "--ignored"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = EngineProcess::spawn(cmd).await.unwrap();
        let error = read_output(&mut process, Duration::from_millis(150))
            .await
            .unwrap_err();
        assert_eq!(error, "Önizleme zaman aşımına uğradı.");
        assert!(process.child.try_wait().unwrap().is_some());
    }
}
