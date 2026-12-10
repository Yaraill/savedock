import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  CircleAlert,
  ClipboardCheck,
  Download,
  FolderOpen,
  RefreshCw,
  Scissors,
  SlidersHorizontal,
  X,
} from "lucide-react";
import type {
  AppSettings,
  ClipboardLinkEvent,
  DownloadRequest,
  EngineInfo,
  EngineProgress,
  HistoryItem,
  MediaMetadata,
  QueueItem,
  RetryOptions,
  TaskStatus,
} from "./types";

const defaultSettings: AppSettings = {
  quality: "source_max",
  outputDir: "",
  browserCookies: "",
  cookiesFile: "",
  clipboardOn: false,
};

function downloadOptions(settings: AppSettings): RetryOptions {
  return {
    output_dir: settings.outputDir.trim(),
    browser_cookies: settings.browserCookies || null,
    cookies_file: settings.cookiesFile.trim() || null,
  };
}

function parseWebUrl(raw: string): URL | null {
  try {
    const url = new URL(raw.trim());
    return url.protocol === "https:" || url.protocol === "http:" ? url : null;
  } catch {
    return null;
  }
}

function detectPlatformLabel(url: URL | null): string {
  if (!url) return "Genel";
  const host = url.hostname.replace(/\.+$/, "");
  const matches = (domain: string) => host === domain || host.endsWith(`.${domain}`);
  if (host === "youtu.be" || matches("youtube.com")) return "YouTube";
  if (matches("instagram.com")) return "Instagram";
  if (matches("x.com") || matches("twitter.com")) return "X (Twitter)";
  return "Genel";
}

function isFinished(status: TaskStatus): boolean {
  return status === "done" || status === "cancelled" || status === "error";
}

function historyUrlKey(url: URL): string {
  const platform = detectPlatformLabel(url);
  const query = new URLSearchParams(url.search);
  for (const key of [...query.keys()]) {
    if (
      key.startsWith("utm_") || key === "fbclid" ||
      (platform === "Instagram" && (key === "igsh" || key === "igshid")) ||
      (platform === "YouTube" && key === "si")
    ) {
      query.delete(key);
    }
  }
  query.sort();
  const hostname = url.hostname.replace(/^www\./, "").replace(/\.+$/, "");
  const port = url.port ? `:${url.port}` : "";
  return `${url.protocol}//${hostname}${port}${url.pathname.replace(/\/+$/, "")}?${query.toString()}`;
}

function formatDuration(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  const parts = [minutes % 60, seconds % 60];
  if (minutes >= 60) parts.unshift(Math.floor(minutes / 60));
  return parts.map((part) => String(part).padStart(2, "0")).join(":");
}

export default function App() {
  const [url, setUrl] = useState("");
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const settingsDraft = useRef<AppSettings | null>(null);
  const instagramHelp = useRef<HTMLDialogElement>(null);
  const { quality, outputDir, browserCookies, cookiesFile, clipboardOn } = settings ?? defaultSettings;
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [clipStart, setClipStart] = useState("");
  const [clipEnd, setClipEnd] = useState("");

  const [listenersReady, setListenersReady] = useState(false);
  const [queue, setQueue] = useState<QueueItem[]>([]);
  const [queueReady, setQueueReady] = useState(false);
  const [listTab, setListTab] = useState<"queue" | "history">("queue");
  const [history, setHistory] = useState<HistoryItem[] | null>();
  const [engines, setEngines] = useState<EngineInfo[]>([]);
  const [updatingEngines, setUpdatingEngines] = useState(false);
  const [engineMsg, setEngineMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const parsedUrl = useMemo(() => parseWebUrl(url), [url]);
  const settingsReady = settings !== null;
  const previewUrl = parsedUrl?.href;
  const previewRequest = useMemo(
    () => settingsReady && previewUrl
      ? { url: previewUrl, browserCookies: browserCookies || null, cookiesFile: cookiesFile.trim() || null }
      : null,
    [settingsReady, previewUrl, browserCookies, cookiesFile]
  );
  const [metadataResult, setMetadataResult] = useState<{
    request: NonNullable<typeof previewRequest>;
    metadata: MediaMetadata;
  } | null>(null);
  const preview = metadataResult?.request === previewRequest ? metadataResult.metadata : null;
  const historyKeys = useMemo(() => new Set((history ?? []).flatMap((item) => {
    const itemUrl = parseWebUrl(item.url);
    return itemUrl ? [historyUrlKey(itemUrl)] : [];
  })), [history]);
  const previouslyDownloaded = parsedUrl !== null && historyKeys.has(historyUrlKey(parsedUrl));
  const platformLabel = url.trim() ? detectPlatformLabel(parsedUrl) : "Link bekleniyor";
  const showInstagramHint =
    parsedUrl !== null &&
    platformLabel === "Instagram" &&
    /\/(?:p|stories)\//i.test(parsedUrl.pathname) &&
    !browserCookies.trim() &&
    !cookiesFile.trim();

  useEffect(() => {
    if (!previewRequest) return;
    let active = true;
    const timer = window.setTimeout(() => {
      void invoke<MediaMetadata>("fetch_metadata", previewRequest)
        .then((metadata) => {
          if (active) setMetadataResult({ request: previewRequest, metadata });
        })
        .catch(() => {
          // Metadata is optional. Keep the download controls available.
        });
    }, 500);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, [previewRequest]);

  useEffect(() => {
    let active = true;
    let refreshTimer: number | undefined;
    let refreshingQueue = false;
    let queueDirty = false;
    let readingClipboard = false;
    let clipboardDirty = false;
    let refreshingHistory = false;
    let historyDirty = false;
    const unlisten: UnlistenFn[] = [];
    const reportError = (err: unknown) => {
      if (active) setErrorMsg(String(err));
    };
    const scheduleQueueRefresh = () => {
      queueDirty = true;
      if (!active || refreshingQueue || refreshTimer !== undefined) return;
      // Batch engine output and keep only one snapshot request in flight.
      refreshTimer = window.setTimeout(() => {
        refreshTimer = undefined;
        refreshingQueue = true;
        queueDirty = false;
        void invoke<QueueItem[]>("get_queue")
          .then((items) => {
            if (!active) return;
            setQueue(items);
            setQueueReady(true);
          })
          .catch(reportError)
          .finally(() => {
            refreshingQueue = false;
            if (queueDirty) scheduleQueueRefresh();
          });
      }, 75);
    };
    const register = async <T,>(name: string, handler: (payload: T) => void) => {
      const stop = await listen<T>(name, ({ payload }) => {
        if (active) handler(payload);
      });
      if (active) unlisten.push(stop);
      else stop();
    };
    const refreshHistory = async () => {
      historyDirty = true;
      if (!active || refreshingHistory) return;
      refreshingHistory = true;
      while (active && historyDirty) {
        historyDirty = false;
        const items = await invoke<HistoryItem[]>("get_history").catch(reportError);
        if (active) setHistory(items ?? null);
      }
      refreshingHistory = false;
    };
    const historyListener = register("download-history-changed", () => void refreshHistory());
    void historyListener.then(refreshHistory).catch(reportError);
    const loadPendingClipboardUrl = async () => {
      clipboardDirty = true;
      if (!active || readingClipboard) return;
      readingClipboard = true;
      while (active && clipboardDirty) {
        clipboardDirty = false;
        const pending = await invoke<string | null>("take_pending_clipboard_url").catch(reportError);
        if (active && pending) setUrl(pending);
      }
      readingClipboard = false;
    };
    const clipboardListener = register<ClipboardLinkEvent>(
      "clipboard-link-detected",
      () => void loadPendingClipboardUrl()
    );
    void clipboardListener.then(loadPendingClipboardUrl).catch(reportError);

    void invoke<AppSettings>("load_settings")
      .then((saved) => {
        if (!active) return;
        settingsDraft.current = saved;
        setSettings(saved);
      })
      .catch(reportError);

    void Promise.all([
      register("download-progress", scheduleQueueRefresh),
      register("download-queue-cleared", scheduleQueueRefresh),
      register<string>("download-history-error", reportError),
      clipboardListener,
      register<EngineProgress>("engine-update-progress", ({ message, percent }) => {
        const pct = percent !== null ? ` (${percent}%)` : "";
        setEngineMsg(`${message}${pct}`);
      }),
    ])
      .then(() => {
        if (!active) return;
        setListenersReady(true);
        scheduleQueueRefresh();
      })
      .catch(reportError);

    void invoke<EngineInfo[]>("check_engines")
      .then((list) => {
        if (active) setEngines((current) => current.length ? current : list);
      })
      .catch(reportError);

    return () => {
      active = false;
      window.clearTimeout(refreshTimer);
      unlisten.forEach((stop) => stop());
    };
  }, []);

  const updateSettings = (change: Partial<AppSettings>) => {
    if (!settingsDraft.current) return;
    const next = { ...settingsDraft.current, ...change };
    settingsDraft.current = next;
    setSettings(next);
    void invoke("save_settings", { settings: next }).catch(async (err) => {
      if (settingsDraft.current !== next) return;
      setErrorMsg(String(err));
      try {
        const saved = await invoke<AppSettings>("load_settings");
        if (settingsDraft.current === next) {
          settingsDraft.current = saved;
          setSettings(saved);
        }
      } catch (reloadError) {
        if (settingsDraft.current === next) setErrorMsg(String(reloadError));
      }
    });
  };

  const browse = async (field: "cookiesFile" | "outputDir") => {
    try {
      const path = await openDialog(
        field === "cookiesFile"
          ? { title: "Çerez dosyasını seçin", multiple: false, filters: [{ name: "Metin dosyası", extensions: ["txt"] }] }
          : { title: "Kayıt klasörünü seçin", multiple: false, directory: true, defaultPath: outputDir || undefined }
      );
      if (path !== null) updateSettings({ [field]: path });
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  const handleUpdateEngines = async () => {
    setUpdatingEngines(true);
    setErrorMsg(null);
    setEngineMsg("Motorlar güncelleniyor...");
    try {
      await invoke("update_core_engines");
      setEngines(await invoke<EngineInfo[]>("check_engines"));
      setEngineMsg("Motorlar güncel.");
    } catch (err) {
      setErrorMsg(String(err));
      setEngineMsg(null);
    } finally {
      setUpdatingEngines(false);
    }
  };

  const enqueueUrl = async (downloadUrl: string) => {
    const trimmed = downloadUrl.trim();
    const current = settingsDraft.current;
    if (!listenersReady || !current || !trimmed) return false;
    setErrorMsg(null);

    const req: DownloadRequest = {
      url: trimmed,
      quality: current.quality,
      ...downloadOptions(current),
      clip_start: clipStart.trim() || null,
      clip_end: clipEnd.trim() || null,
    };

    try {
      await invoke("enqueue_download", { req });
      return true;
    } catch (err) {
      setErrorMsg(String(err));
      return false;
    }
  };

  const handleEnqueue = async () => {
    if (await enqueueUrl(url)) setUrl((current) => current === url ? "" : current);
  };

  const handleRedownload = async (downloadUrl: string) => {
    if (await enqueueUrl(downloadUrl)) setListTab("queue");
  };

  const openDownloadFolder = (path: string) =>
    void invoke("open_download_folder", { path }).catch((err) => setErrorMsg(String(err)));

  const handleRetry = async (taskId: string) => {
    const current = settingsDraft.current;
    if (!current || !listenersReady) return;
    setErrorMsg(null);
    try {
      await invoke("retry_download", { taskId, options: downloadOptions(current) });
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  const handleCancel = async (taskId: string) => {
    try {
      await invoke("cancel_download", { taskId });
    } catch (err) {
      setErrorMsg(String(err));
    }
  };

  const instagramHelpButton = (
    <button
      type="button"
      aria-haspopup="dialog"
      aria-controls="instagram-help"
      onClick={() => instagramHelp.current?.showModal()}
      className="shrink-0 rounded px-1.5 py-0.5 text-[11px] font-medium text-zinc-300 underline underline-offset-2 hover:text-white focus-visible:outline-2 focus-visible:outline-zinc-400"
    >
      Nasıl Yapılır?
    </button>
  );

  return (
    <div className="min-h-screen bg-zinc-950 text-zinc-100 p-6 flex flex-col gap-5 select-none">
      <header className="flex items-center justify-between">
        <div>
          <h1 className="text-xl font-semibold tracking-tight">SaveDock</h1>
          <p className="text-xs text-zinc-400">
            YouTube · Instagram · X — Kaynak kalitesinde yerel indirici
          </p>
        </div>

        <div className="flex items-center gap-2">
          <button
            onClick={() => updateSettings({ clipboardOn: !settingsDraft.current?.clipboardOn })}
            disabled={!listenersReady || !settings}
            className={`flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium border transition ${
              clipboardOn
                ? "bg-emerald-500/15 border-emerald-500/40 text-emerald-300"
                : "bg-zinc-900 border-zinc-800 text-zinc-400 hover:text-zinc-200"
            }`}
          >
            <ClipboardCheck className="w-3.5 h-3.5" />
            Pano İzleyici {clipboardOn ? "Açık" : "Kapalı"}
          </button>

          <button
            onClick={handleUpdateEngines}
            disabled={!listenersReady || updatingEngines}
            className="flex items-center gap-1.5 px-3 py-1.5 rounded-lg text-xs font-medium bg-zinc-900 border border-zinc-800 hover:bg-zinc-800 disabled:opacity-50"
          >
            <RefreshCw className={`w-3.5 h-3.5 ${updatingEngines ? "animate-spin" : ""}`} />
            Motorları Güncelle
          </button>
        </div>
      </header>

      <div className="flex flex-wrap items-center gap-2 text-xs">
        {engines.map((eng) => (
          <span
            key={eng.name}
            className={`px-2.5 py-1 rounded-md border ${
              eng.installed
                ? "bg-zinc-900 border-zinc-800 text-zinc-300"
                : "bg-red-500/10 border-red-500/30 text-red-300"
            }`}
          >
            <span
              className={`inline-block w-1.5 h-1.5 rounded-full mr-1.5 ${
                eng.installed ? "bg-emerald-400" : "bg-red-400"
              }`}
            />
            {eng.name} {eng.installed ? "" : "(Eksik)"}
          </span>
        ))}
        {engineMsg && <span className="text-zinc-400 ml-2">{engineMsg}</span>}
      </div>

      <section className="bg-zinc-900/70 border border-zinc-800 rounded-xl p-4 flex flex-col gap-3">
        <div className="flex gap-2">
          <div className="relative flex-1">
            <input
              type="text"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              onKeyDown={(e) => e.key === "Enter" && handleEnqueue()}
              placeholder="YouTube, Instagram (post/reel/story) veya X linkini yapıştır..."
              className="w-full bg-zinc-950 border border-zinc-800 rounded-lg px-3.5 py-2.5 pr-24 text-sm focus:outline-none focus:border-zinc-600"
            />
            <span className="absolute right-2.5 top-1/2 -translate-y-1/2 text-[11px] px-2 py-0.5 rounded bg-zinc-800 text-zinc-300">
              {platformLabel}
            </span>
          </div>

          <button
            onClick={handleEnqueue}
            disabled={!listenersReady || !settings}
            className="flex items-center gap-2 px-5 py-2.5 rounded-lg bg-zinc-100 text-zinc-950 font-medium text-sm hover:bg-white transition"
          >
            <Download className="w-4 h-4" />
            İndir
          </button>
        </div>

        {preview && (
          <div className="flex items-center gap-3 rounded-lg border border-zinc-800 bg-zinc-950/60 p-2.5">
            {preview.thumbnail_url && (
              <img
                key={preview.thumbnail_url}
                src={preview.thumbnail_url}
                referrerPolicy="no-referrer"
                alt=""
                onError={(event) => { event.currentTarget.hidden = true; }}
                className="aspect-video w-24 shrink-0 rounded-md object-cover"
              />
            )}
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm font-medium text-zinc-100" title={preview.title}>
                {preview.title}
              </p>
              {(preview.uploader || preview.duration_seconds !== null) && (
                <div className="mt-0.5 flex items-center gap-2 text-xs text-zinc-400">
                  {preview.uploader && <span className="truncate" title={preview.uploader}>{preview.uploader}</span>}
                  {preview.duration_seconds !== null && (
                    <span className="shrink-0 tabular-nums">{formatDuration(preview.duration_seconds)}</span>
                  )}
                </div>
              )}
            </div>
          </div>
        )}

        {previouslyDownloaded && (
          <p className="flex items-center gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-300">
            <CircleAlert aria-hidden="true" className="size-3.5 shrink-0" />
            Bu bağlantı daha önce indirildi.
          </p>
        )}

        {showInstagramHint && (
          <div className="flex flex-wrap items-center gap-x-2 rounded-md border border-zinc-800 bg-zinc-900 px-2.5 py-1.5 text-xs text-zinc-400">
            <p>Instagram fotoğraf/hikayeleri için oturum gerekir.</p>
            {instagramHelpButton}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex gap-1.5 bg-zinc-950 p-1 rounded-lg border border-zinc-800">
            {(
              [
                ["source_max", "Saf Kaynak (MKV)"],
                ["compatible_mp4", "Uyumlu MP4"],
                ["audio_only", "Sadece Ses (MP3)"],
              ] as const
            ).map(([val, label]) => (
              <button
                key={val}
                onClick={() => updateSettings({ quality: val })}
                disabled={!settings}
                className={`px-3 py-1 rounded-md text-xs font-medium transition ${
                  quality === val
                    ? "bg-zinc-800 text-white"
                    : "text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          <button
            onClick={() => setShowAdvanced((s) => !s)}
            className="flex items-center gap-1.5 text-xs text-zinc-400 hover:text-zinc-200"
          >
            <SlidersHorizontal className="w-3.5 h-3.5" />
            Kesit / Çerez / Klasör
          </button>
        </div>

        {showAdvanced && (
          <div className="grid grid-cols-1 md:grid-cols-3 gap-3 pt-2 border-t border-zinc-800 text-xs">
            <div className="flex flex-col gap-1">
              <label className="text-zinc-400 flex items-center gap-1">
                <Scissors className="w-3 h-3" /> Kesit Aralığı (YouTube)
              </label>
              <div className="flex gap-1.5">
                <input
                  value={clipStart}
                  onChange={(e) => setClipStart(e.target.value)}
                  placeholder="00:01:00"
                  className="w-1/2 bg-zinc-950 border border-zinc-800 rounded px-2 py-1.5"
                />
                <input
                  value={clipEnd}
                  onChange={(e) => setClipEnd(e.target.value)}
                  placeholder="00:01:45"
                  className="w-1/2 bg-zinc-950 border border-zinc-800 rounded px-2 py-1.5"
                />
              </div>
            </div>

            <div className="flex flex-col gap-1">
              <label className="text-zinc-400">Tarayıcı Çerezi (Story için)</label>
              <select
                value={browserCookies}
                onChange={(e) => updateSettings({ browserCookies: e.target.value })}
                disabled={!settings}
                className="bg-zinc-950 border border-zinc-800 rounded px-2 py-1.5"
              >
                <option value="">Yok (Girişsiz)</option>
                <option value="chrome">Chrome</option>
                <option value="edge">Edge</option>
                <option value="firefox">Firefox</option>
                <option value="brave">Brave</option>
              </select>
              <div className="mt-1 flex flex-wrap items-center gap-x-1">
                <label className="text-zinc-400" htmlFor="cookies-file">
                  cookies.txt dosya yolu
                </label>
                {instagramHelpButton}
              </div>
              <div className="flex gap-1.5">
                <input
                  id="cookies-file"
                  value={cookiesFile}
                  onChange={(e) => updateSettings({ cookiesFile: e.target.value })}
                  disabled={!settings}
                  className="min-w-0 flex-1 bg-zinc-950 border border-zinc-800 rounded px-2 py-1.5"
                />
                <button
                  onClick={() => void browse("cookiesFile")}
                  disabled={!settings}
                  aria-label="Çerez dosyasına gözat"
                  className="shrink-0 rounded border border-zinc-800 px-2 hover:bg-zinc-800"
                >
                  Gözat
                </button>
              </div>
              <p className="text-[11px] text-zinc-400">
                Chrome/Brave/Edge’de şifreleme engeli olursa Firefox veya cookies.txt kullanın.
              </p>
            </div>

            <div className="flex flex-col gap-1">
              <label className="text-zinc-400" htmlFor="output-dir">Kayıt Klasörü</label>
              <div className="flex gap-1.5">
                <input
                  id="output-dir"
                  value={outputDir}
                  onChange={(e) => updateSettings({ outputDir: e.target.value })}
                  disabled={!settings}
                  className="min-w-0 flex-1 bg-zinc-950 border border-zinc-800 rounded px-2 py-1.5"
                />
                <button
                  onClick={() => void browse("outputDir")}
                  disabled={!settings}
                  aria-label="Kayıt klasörüne gözat"
                  className="shrink-0 rounded border border-zinc-800 px-2 hover:bg-zinc-800"
                >
                  Gözat
                </button>
              </div>
            </div>
          </div>
        )}

        {errorMsg && (
          <p className="text-xs text-red-400 bg-red-500/10 border border-red-500/20 rounded-lg px-3 py-2">
            {errorMsg}
          </p>
        )}
      </section>

      <section className="flex-1 flex flex-col gap-2 overflow-y-auto">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div role="group" aria-label="İndirme listeleri" className="flex gap-1 rounded-lg border border-zinc-800 bg-zinc-950 p-1">
            {([
              ["queue", `Kuyruk (${queue.length})`],
              ["history", `Geçmiş (${history?.length ?? 0})`],
            ] as const).map(([tab, label]) => (
              <button
                key={tab}
                type="button"
                aria-pressed={listTab === tab}
                onClick={() => setListTab(tab)}
                className={`rounded-md px-3 py-1.5 text-xs font-medium ${
                  listTab === tab ? "bg-zinc-800 text-zinc-100" : "text-zinc-400 hover:text-zinc-100"
                }`}
              >
                {label}
              </button>
            ))}
          </div>
          {listTab === "queue" && queue.some((item) => isFinished(item.status)) && (
            <button
              onClick={() => void invoke("clear_finished_tasks").catch((err) => setErrorMsg(String(err)))}
              className="rounded-md border border-zinc-800 px-2.5 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
            >
              Bitenleri Temizle
            </button>
          )}
          {listTab === "history" && !!history?.length && (
            <button
              onClick={() => void invoke("clear_history").catch((err) => setErrorMsg(String(err)))}
              className="rounded-md border border-zinc-800 px-2.5 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
            >
              Geçmişi Temizle
            </button>
          )}
        </div>
        {listTab === "history" && (
          history?.length ? history.map((item) => (
            <div key={item.id} className="rounded-lg border border-zinc-800 bg-zinc-900/60 p-3 flex flex-wrap items-center justify-between gap-3">
              <div className="flex min-w-0 flex-1 basis-56 flex-col gap-1.5">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="rounded bg-zinc-800 px-2 py-0.5 text-[11px] text-zinc-300">{item.platform_label}</span>
                  <time className="text-[11px] text-zinc-400">{new Date(item.completed_at * 1000).toLocaleString()}</time>
                </div>
                <span className="truncate text-xs text-zinc-200" title={item.url}>{item.url}</span>
              </div>
              <div className="flex flex-wrap items-center gap-1">
                <button
                  onClick={() => openDownloadFolder(item.target_dir)}
                  className="flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                  Klasörde Göster
                </button>
                <button
                  onClick={() => void handleRedownload(item.url)}
                  disabled={!settings || !listenersReady}
                  className="flex items-center gap-1.5 rounded-md px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800 disabled:opacity-50"
                >
                  <Download className="h-3.5 w-3.5" />
                  Tekrar İndir
                </button>
                <button
                  onClick={() => void invoke("remove_history_item", { id: item.id }).catch((err) => setErrorMsg(String(err)))}
                  className="rounded-md p-1 text-zinc-400 hover:bg-zinc-800 hover:text-red-300"
                  aria-label="Geçmiş kaydını sil"
                  title="Geçmiş kaydını sil"
                >
                  <X className="h-4 w-4" />
                </button>
              </div>
            </div>
          )) : (
            <div className="flex-1 flex items-center justify-center rounded-xl border border-dashed border-zinc-800 text-xs text-zinc-500">
              {history === undefined ? "Geçmiş yükleniyor..." : history === null ? "Geçmiş yüklenemedi." : "Henüz indirme geçmişi yok."}
            </div>
          )
        )}
        {listTab === "queue" && (queue.length === 0 ? (
          <div className="flex-1 flex items-center justify-center border border-dashed border-zinc-800 rounded-xl text-xs text-zinc-500">
            {queueReady ? "Henüz indirme yok. Link yapıştırıp Enter'a basabilirsin." : "Kuyruk yükleniyor..."}
          </div>
        ) : (
          queue.map((item) => (
            <div
              key={item.task_id}
              className={`border rounded-lg p-3 flex flex-col gap-2 ${
                item.status === "error" ? "border-red-500/40 bg-red-950/20" : "border-zinc-800 bg-zinc-900/60"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <div className="min-w-0 flex items-center gap-2">
                  <span className="text-[11px] px-2 py-0.5 rounded bg-zinc-800 text-zinc-300 shrink-0">
                    {item.platform_label}
                  </span>
                  <span className="text-xs text-zinc-200 truncate">{item.url}</span>
                  {item.status === "error" && (
                    <span className="shrink-0 rounded bg-red-500/20 px-2 py-0.5 text-[11px] font-medium text-red-300">
                      Hata
                    </span>
                  )}
                </div>

                {!isFinished(item.status) && (
                  <button
                    onClick={() => handleCancel(item.task_id)}
                    className="text-zinc-400 hover:text-red-400 p-1"
                    title="İptal et"
                  >
                    <X className="w-4 h-4" />
                  </button>
                )}
                {item.status === "error" && (
                  <button
                    onClick={() => void handleRetry(item.task_id)}
                    disabled={!settings || !listenersReady}
                    className="shrink-0 rounded-md border border-red-500/40 px-2 py-1 text-xs font-medium text-red-300 hover:bg-red-500/15"
                  >
                    Tekrar Dene
                  </button>
                )}
                {item.status === "done" && (
                  <button
                    onClick={() => openDownloadFolder(item.target_dir)}
                    className="flex shrink-0 items-center gap-1.5 rounded-md px-2 py-1 text-xs text-zinc-300 hover:bg-zinc-800"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                    Klasörde Göster
                  </button>
                )}
              </div>

              {item.status === "error" ? (
                <p className="whitespace-pre-line break-words text-xs text-red-300">
                  {item.last_line}
                </p>
              ) : (
                <>
                  <div className="w-full h-1.5 bg-zinc-800 rounded-full overflow-hidden">
                    <div
                      className={`h-full transition-all duration-200 ${
                        item.status === "done" ? "bg-emerald-500" : "bg-zinc-200"
                      }`}
                      style={{ width: `${item.percent}%` }}
                    />
                  </div>
                  <div className="flex items-center justify-between text-[11px] text-zinc-400">
                    <span className="truncate max-w-[80%]" title={item.last_line}>
                      {item.last_line}
                    </span>
                    <span>{item.percent}%</span>
                  </div>
                </>
              )}
            </div>
          ))
        ))}
      </section>

      <dialog
        ref={instagramHelp}
        id="instagram-help"
        aria-labelledby="instagram-help-title"
        className="m-auto max-h-[calc(100dvh_-_2rem)] w-[calc(100%_-_2rem)] max-w-lg overflow-y-auto rounded-xl border border-zinc-700 bg-zinc-900 p-5 text-zinc-100 shadow-2xl backdrop:bg-black/70"
      >
        <div className="flex items-center justify-between gap-3">
          <h2 id="instagram-help-title" className="text-base font-semibold">
            Instagram oturumu nasıl bağlanır?
          </h2>
          <button
            type="button"
            aria-label="Kapat"
            onClick={() => instagramHelp.current?.close()}
            className="shrink-0 rounded-md p-1.5 text-zinc-400 hover:bg-zinc-800 hover:text-white focus-visible:outline-2 focus-visible:outline-zinc-400"
          >
            <X className="size-4" />
          </button>
        </div>
        <div className="mt-4 space-y-4 text-sm">
          <section>
            <h3 className="font-medium">Yol 1 — Firefox (En Kolay)</h3>
            <ol className="mt-1 list-decimal space-y-1 pl-5 text-zinc-300">
              <li>Firefox’ta Instagram’a, tercihen yedek bir hesapla, giriş yapın.</li>
              <li><strong>Kesit / Çerez / Klasör</strong> bölümündeki <strong>Tarayıcı Çerezi</strong> menüsünden <strong>Firefox</strong> seçin.</li>
              <li>Linki yapıştırıp indirin.</li>
            </ol>
          </section>
          <section>
            <h3 className="font-medium">Yol 2 — Chrome / Brave / Edge (<code>cookies.txt</code>)</h3>
            <ol className="mt-1 list-decimal space-y-1 pl-5 text-zinc-300">
              <li>Tarayıcıya <strong>Get cookies.txt LOCALLY</strong> eklentisini kurun.</li>
              <li><code>instagram.com</code> açıkken eklentide <strong>Export</strong> düğmesine basıp dosyayı bilgisayarınıza kaydedin.</li>
              <li>SaveDock’ta <code>cookies.txt</code> yanındaki <strong>Gözat</strong> düğmesiyle dosyayı seçin.</li>
            </ol>
          </section>
        </div>
        <p className="mt-4 border-t border-zinc-800 pt-3 text-xs text-zinc-400">
          Çerez dosyası cihazınızda kalır. Oturum çerezleri yalnızca Instagram’a kimlik doğrulama için iletilir.
        </p>
      </dialog>
    </div>
  );
}
