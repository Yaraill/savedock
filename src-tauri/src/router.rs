use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    #[serde(rename = "youtube")]
    YouTube,
    InstagramReel,
    InstagramMedia,
    TwitterX,
    Generic,
}

impl Platform {
    pub fn label(&self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::InstagramReel | Self::InstagramMedia => "Instagram",
            Self::TwitterX => "X (Twitter)",
            Self::Generic => "Genel",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMode {
    #[default]
    SourceMax,
    CompatibleMp4,
    AudioOnly,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DownloadRequest {
    pub url: String,
    pub quality: QualityMode,
    pub output_dir: String,
    pub browser_cookies: Option<String>,
    pub cookies_file: Option<String>,
    pub clip_start: Option<String>,
    pub clip_end: Option<String>,
}

pub struct EngineCommand {
    pub binary: &'static str,
    pub args: Vec<OsString>,
    pub platform: Platform,
    pub target_dir: PathBuf,
}

pub(crate) fn clean_cookie_file(path: Option<&str>) -> Option<&Path> {
    path.map(|path| path.trim_matches(|c: char| c.is_whitespace() || c == '"'))
        .filter(|path| !path.is_empty())
        .map(Path::new)
}

pub(crate) fn add_cookie_args(
    args: &mut Vec<OsString>,
    cookie_file: Option<&Path>,
    browser: Option<&str>,
) {
    if let Some(path) = cookie_file {
        args.extend(["--cookies".into(), path.as_os_str().into()]);
    } else if let Some(browser) = browser.map(str::trim).filter(|name| !name.is_empty()) {
        args.extend(["--cookies-from-browser".into(), browser.into()]);
    }
}

fn matches_domain(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

pub fn classify_url(raw: &str) -> Result<(Url, Platform), String> {
    let parsed = Url::parse(raw.trim()).map_err(|_| "Geçersiz URL biçimi.".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("Sadece http/https bağlantıları desteklenir.".to_string());
    }

    let host = parsed.host_str().unwrap_or_default().trim_end_matches('.');
    let path = parsed.path().to_lowercase();

    let platform = if host == "youtu.be" || matches_domain(host, "youtube.com") {
        Platform::YouTube
    } else if matches_domain(host, "instagram.com") {
        if path.contains("/reel/") || path.contains("/reels/") {
            Platform::InstagramReel
        } else {
            Platform::InstagramMedia
        }
    } else if matches_domain(host, "x.com") || matches_domain(host, "twitter.com") {
        Platform::TwitterX
    } else {
        Platform::Generic
    };

    Ok((parsed, platform))
}

pub fn build_command(
    req: &DownloadRequest,
    local_ffmpeg: Option<&Path>,
) -> Result<EngineCommand, String> {
    let (parsed, platform) = classify_url(&req.url)?;
    let url_arg = OsString::from(parsed.as_str());
    let cookie_file = clean_cookie_file(req.cookies_file.as_deref());
    if cookie_file.is_some_and(|path| !path.is_file()) {
        return Err("Belirtilen cookies.txt dosyası bulunamadı.".into());
    }
    let browser = req.browser_cookies.as_deref();

    let folder_name = match platform {
        Platform::YouTube => "YouTube",
        Platform::InstagramReel | Platform::InstagramMedia => "Instagram",
        Platform::TwitterX => "X",
        Platform::Generic => "Other",
    };
    let output_dir = req.output_dir.trim();
    if output_dir.is_empty() {
        return Err("Kayıt klasörü boş bırakılamaz.".into());
    }
    let target_dir = std::path::absolute(Path::new(output_dir).join(folder_name))
        .map_err(|e| format!("Kayıt klasörü çözümlenemedi: {e}"))?;

    let use_gallery_dl = matches!(platform, Platform::InstagramMedia | Platform::TwitterX)
        && !matches!(req.quality, QualityMode::AudioOnly);

    if use_gallery_dl {
        let mut args = vec!["-d".into(), target_dir.as_os_str().into()];
        add_cookie_args(&mut args, cookie_file, browser);
        args.extend(["--".into(), url_arg]);
        return Ok(EngineCommand {
            binary: "gallery-dl",
            args,
            platform,
            target_dir,
        });
    }

    let mut args = vec![
        "--newline".into(),
        "-P".into(),
        target_dir.as_os_str().into(),
        "-o".into(),
        "%(uploader)s - %(title).80s [%(id)s].%(ext)s".into(),
    ];

    if let Some(ffmpeg) = local_ffmpeg.filter(|path| path.is_absolute()) {
        args.extend(["--ffmpeg-location".into(), ffmpeg.as_os_str().to_owned()]);
    }

    match req.quality {
        QualityMode::SourceMax => {
            args.extend([
                "-f".into(),
                "bv*+ba/b".into(),
                "--merge-output-format".into(),
                "mkv".into(),
            ]);
        }
        QualityMode::CompatibleMp4 => {
            args.extend([
                "-f".into(),
                "bv*[vcodec^=avc1]+ba[acodec^=mp4a]/b[ext=mp4]/bv*+ba/b".into(),
                "--merge-output-format".into(),
                "mp4".into(),
            ]);
        }
        QualityMode::AudioOnly => {
            args.extend([
                "-f".into(),
                "bestaudio/best".into(),
                "-x".into(),
                "--audio-format".into(),
                "mp3".into(),
                "--embed-thumbnail".into(),
                "--add-metadata".into(),
            ]);
        }
    }

    if let (Some(start), Some(end)) = (&req.clip_start, &req.clip_end) {
        if !start.trim().is_empty() && !end.trim().is_empty() {
            args.extend([
                "--download-sections".into(),
                format!("*{}-{}", start.trim(), end.trim()).into(),
            ]);
        }
    }

    add_cookie_args(&mut args, cookie_file, browser);

    args.extend(["--".into(), url_arg]);

    Ok(EngineCommand {
        binary: "yt-dlp",
        args,
        platform,
        target_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_http_hosts_on_a_domain_boundary_receive_a_platform_label() {
        for scheme in ["http", "HTTPS"] {
            for (domain, label) in [
                ("youtube.com", "YouTube"),
                ("instagram.com", "Instagram"),
                ("twitter.com", "X (Twitter)"),
                ("x.com", "X (Twitter)"),
            ] {
                for (host, expected) in [
                    (domain.to_uppercase(), label),
                    (format!("M.{domain}."), label),
                    (format!("evil-{domain}"), "Genel"),
                    (format!("not{domain}"), "Genel"),
                    (format!("{domain}.example"), "Genel"),
                    (format!("{domain}@example.org"), "Genel"),
                ] {
                    let raw = format!(" \t{scheme}://{host}/reel/1 \r\n");
                    assert_eq!(classify_url(&raw).unwrap().1.label(), expected, "{raw}");
                }
            }
        }
        assert_eq!(
            classify_url("https://YOUTU.BE/a").unwrap().1.label(),
            "YouTube"
        );
        for raw in [
            "",
            "not a url",
            "//youtube.com",
            "https://",
            "ftp://x.com/v",
            "file:///youtube.com",
            "data:text/plain,x",
            "javascript:alert(1)",
        ] {
            assert!(classify_url(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn command_matrix_keeps_the_url_last_and_only_overrides_an_installed_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();
        let bare = crate::updater::binary_in(None, "ffmpeg");
        let path = dir.path().join(&bare);
        for installed in [false, true] {
            if installed {
                std::fs::write(&path, b"fixture").unwrap();
            }
            let resolved = crate::updater::binary_in(Some(dir.path()), "ffmpeg");
            assert_eq!(&resolved, if installed { &path } else { &bare });
            for quality in [
                QualityMode::SourceMax,
                QualityMode::CompatibleMp4,
                QualityMode::AudioOnly,
            ] {
                for host in ["youtube.com", "instagram.com", "x.com", "example.org"] {
                    let req = DownloadRequest {
                        url: format!("https://{host}/p/--cookies?name=-o"),
                        quality,
                        output_dir: dir.path().display().to_string(),
                        browser_cookies: Some("  ".into()),
                        cookies_file: None,
                        clip_start: Some("00:01".into()),
                        clip_end: Some("00:04".into()),
                    };
                    let cmd = build_command(&req, Some(&resolved)).unwrap();
                    assert!(cmd.args.ends_with(&["--".into(), req.url.into()]));
                    assert_eq!(cmd.args.iter().filter(|arg| *arg == "--").count(), 1);
                    assert!(!cmd.args.iter().any(|arg| arg == "--cookies-from-browser"));
                    assert_eq!(
                        cmd.args
                            .windows(2)
                            .find(|pair| pair[0] == "--ffmpeg-location")
                            .map(|pair| pair[1].as_os_str()),
                        (installed && cmd.binary == "yt-dlp").then_some(path.as_os_str())
                    );
                }
            }
        }
    }

    #[test]
    fn cookie_path_cleaning_is_idempotent_and_preserves_internal_spaces() {
        for left in ["", "\"", "  \"", "\t\"  "] {
            for right in ["", "\"  ", "\r\n"] {
                for name in ["", r"C:\Çerez Dosyaları\cookies.txt"] {
                    let raw = format!("{left}{name}{right}");
                    let path = clean_cookie_file(Some(&raw));
                    assert_eq!(path, (!name.is_empty()).then(|| Path::new(name)));
                    assert_eq!(path, clean_cookie_file(path.and_then(Path::to_str)));
                }
            }
        }
    }

    #[test]
    fn cookie_file_takes_priority_for_both_download_engines() {
        let path =
            std::env::temp_dir().join(format!("SaveDock çerez {}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&path, "# Netscape HTTP Cookie File\n").unwrap();
        for (url, engine) in [
            ("https://www.instagram.com/reel/test/", "yt-dlp"),
            ("https://www.instagram.com/p/test/", "gallery-dl"),
        ] {
            let mut request = DownloadRequest {
                url: url.into(),
                quality: QualityMode::SourceMax,
                output_dir: "downloads".into(),
                browser_cookies: Some("firefox".into()),
                cookies_file: Some(format!("  \"{}\"  ", path.display())),
                clip_start: None,
                clip_end: None,
            };
            let command = build_command(&request, None).unwrap();
            assert_eq!(command.binary, engine);
            assert!(command
                .args
                .windows(2)
                .any(|pair| pair[0] == "--cookies" && pair[1] == path.as_os_str()));
            assert!(!command
                .args
                .iter()
                .any(|arg| arg == "--cookies-from-browser"));

            request.cookies_file = Some("  ".into());
            let command = build_command(&request, None).unwrap();
            assert!(!command.args.iter().any(|arg| arg == "--cookies"));
            assert!(command
                .args
                .windows(2)
                .any(|pair| pair[0] == "--cookies-from-browser" && pair[1] == "firefox"));
        }
        std::fs::remove_file(path).unwrap();
    }
}
