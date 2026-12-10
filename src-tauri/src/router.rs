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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityMode {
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
    pub clip_start: Option<String>,
    pub clip_end: Option<String>,
}

pub struct EngineCommand {
    pub binary: &'static str,
    pub args: Vec<OsString>,
    pub platform: Platform,
    pub target_dir: PathBuf,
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
        if let Some(browser) = &req.browser_cookies {
            args.extend(["--cookies-from-browser".into(), browser.into()]);
        }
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

    if let Some(ffmpeg) = local_ffmpeg {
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

    if let Some(browser) = &req.browser_cookies {
        args.extend(["--cookies-from-browser".into(), browser.into()]);
    }

    args.extend(["--".into(), url_arg]);

    Ok(EngineCommand {
        binary: "yt-dlp",
        args,
        platform,
        target_dir,
    })
}
