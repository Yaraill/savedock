# SaveDock

Lightweight, local-first desktop media downloader built with **Tauri v2 (Rust)** and **React + Tailwind CSS**.

Supports **YouTube**, **Instagram** (posts, carousels, reels, stories), and **X (Twitter)** with source-quality remuxing (zero re-encoding), concurrent queue management, clip trimming, opt-in zero-CPU clipboard watching, and a ~4-5 MB system-tray background mode.

## Features

- **Source Quality (Zero Re-encoding):** Pulls the highest available stream and remuxes via `ffmpeg` (`-c copy`) into MKV or compatible H.264/AAC MP4.
- **Audio Mode:** Extracts best audio to MP3 with embedded cover art and metadata.
- **YouTube Clip Trimming:** Download only a specific timestamp range (`--download-sections`) without fetching the full video.
- **Ultra-Low Background Footprint:** Closing the window destroys the WebView while keeping the Rust core in the System Tray (~4-5 MB RAM).
- **Zero-CPU Clipboard Watcher:** Opt-in OS-event listener (`clipboard-master`) that detects copied YouTube/Instagram/X links without polling.
- **Built-in Engine Updater:** Downloads and updates `yt-dlp` and `gallery-dl` into the local app data directory with one click.
- **Persistent Settings** keep your quality, download folder, cookie source, and clipboard watcher preferences across restarts.
- **Native File and Folder Pickers** let you select a `cookies.txt` file or download folder from your desktop.
- **Windows Process-Tree Cancellation** uses a Win32 Job Object to stop the download engine and helpers such as `ffmpeg` together.

## Instagram Photos & Stories (Authentication Note)

Instagram photo posts (`/p/`) and stories (`/stories/`) may return `401 Unauthorized` when Instagram requires a signed-in session. A secondary Instagram account is recommended to keep this session separate from your main account.

- **Firefox** is the simplest option. Sign in to Instagram in Firefox, select **Firefox** under **Kesit / Çerez / Klasör → Tarayıcı Çerezi**, then paste the link and download it.
- **Chrome, Brave, or Edge** can use a local `cookies.txt` file. Open `instagram.com` while signed in, export the current site's cookies with **Get cookies.txt LOCALLY**, and select the file via **Gözat** next to `cookies.txt` in SaveDock. [Get cookies.txt LOCALLY on the Chrome Web Store](https://chromewebstore.google.com/detail/get-cookiestxt-locally/cclelndahbckbenkjhflpdbgdldlbecc)

SaveDock processes downloads and cookie files entirely on your device. The download engine connects directly to Instagram and sends the session cookies needed to authenticate.

## Local Development

Development requires [Node.js 20+](https://nodejs.org/) and [Rust](https://rustup.rs/). The locked Windows dependencies require Rust 1.94 or later. Install `ffmpeg` on PATH or in `%LOCALAPPDATA%\dev.savedock.app\bin\`.

```bash
npm install
npm run tauri dev
```

Run the frontend regression tests with `npm test` on Node.js 22.6+ and the backend tests with `cargo test --manifest-path src-tauri/Cargo.toml`.

## Production Build

```bash
npm run tauri build
```

## Disclaimer

SaveDock is intended solely for personal archiving and content you have the right or permission to download. It does not circumvent DRM or access unauthorized private content. Users are responsible for complying with applicable copyright laws and platform Terms of Service.
