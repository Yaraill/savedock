export type Platform =
  | "youtube"
  | "instagram_reel"
  | "instagram_media"
  | "twitter_x"
  | "generic";

export type QualityMode = "source_max" | "compatible_mp4" | "audio_only";

export interface DownloadRequest {
  url: string;
  quality: QualityMode;
  output_dir: string;
  browser_cookies: string | null;
  clip_start: string | null;
  clip_end: string | null;
}

export interface ProgressPayload {
  task_id: string;
  status: "queued" | "running" | "done" | "cancelled" | "error";
  line: string;
}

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

export interface ClipboardLinkEvent {
  url: string;
  platform: Platform;
}

export interface QueueItem {
  taskId: string;
  url: string;
  platformLabel: string;
  quality: QualityMode;
  accepted: boolean;
  status: ProgressPayload["status"];
  percent: number;
  lastLine: string;
}
