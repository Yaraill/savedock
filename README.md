# SaveDock

Lightweight, local-first desktop media downloader built with **Tauri v2 (Rust)** and **React + Tailwind CSS**.

Supports **YouTube**, **Instagram** (posts, carousels, reels, stories), and **X (Twitter)** with source-quality remuxing (zero re-encoding), concurrent queue management, clip trimming, opt-in zero-CPU clipboard watching, and a ~15 MB system-tray background mode.

## Features

- **Source Quality (Zero Re-encoding):** Pulls the highest available stream and remuxes via `ffmpeg` (`-c copy`) into MKV or compatible H.264/AAC MP4.
- **Audio Mode:** Extracts best audio to MP3 with embedded cover art and metadata.
- **YouTube Clip Trimming:** Download only a specific timestamp range (`--download-sections`) without fetching the full video.
- **Ultra-Low Background Footprint:** Closing the window destroys the WebView while keeping the Rust core in the System Tray (~15 MB RAM).
- **Zero-CPU Clipboard Watcher:** Opt-in OS-event listener (`clipboard-master`) that detects copied YouTube/Instagram/X links without polling.
- **Built-in Engine Updater:** Downloads and updates `yt-dlp` and `gallery-dl` into the local app data directory with one click.

## Local Development

Prerequisites: [Node.js 20+](https://nodejs.org/), [Rust](https://rustup.rs/), and `ffmpeg` (on PATH or in `%LOCALAPPDATA%\SaveDock\bin\`).

```bash
npm install
npm run tauri dev
```

## Production Build

```bash
npm run tauri build
```

## Disclaimer

SaveDock is intended solely for personal archiving and content you have the right or permission to download. It does not circumvent DRM or access unauthorized private content. Users are responsible for complying with applicable copyright laws and platform Terms of Service.
