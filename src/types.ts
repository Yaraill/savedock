export type Platform =
  | "youtube"
  | "instagram_reel"
  | "instagram_media"
  | "twitter_x"
  | "generic";

export type QualityMode = "source_max" | "compatible_mp4" | "audio_only";

export interface AppSettings {
  quality: QualityMode;
  outputDir: string;
  browserCookies: string;
  cookiesFile: string;
  clipboardOn: boolean;
}

export interface DownloadRequest {
  url: string;
  quality: QualityMode;
  output_dir: string;
  browser_cookies: string | null;
  cookies_file?: string | null;
  clip_start: string | null;
  clip_end: string | null;
}

export type RetryOptions = Pick<DownloadRequest, "output_dir" | "browser_cookies" | "cookies_file">;

export type TaskStatus = "queued" | "running" | "done" | "cancelled" | "error";

export interface EngineInfo {
  name: string;
  installed: boolean;
  version: string | null;
  path: string;
}

export interface EngineProgress {
  engine: string;
  message: string;
  percent: number | null;
}

export interface MediaMetadata {
  title: string;
  uploader: string | null;
  duration_seconds: number | null;
  thumbnail_url: string | null;
}

export interface ClipboardLinkEvent {
  url: string;
  platform: Platform;
}

export interface QueueItem {
  task_id: string;
  url: string;
  platform_label: string;
  quality: QualityMode;
  status: TaskStatus;
  percent: number;
  last_line: string;
  target_dir: string;
}

export interface HistoryItem {
  id: string;
  url: string;
  platform_label: string;
  quality: QualityMode;
  target_dir: string;
  completed_at: number;
}
