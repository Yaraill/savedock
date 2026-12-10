export function parseWebUrl(raw: string): URL | null {
  try {
    const url = new URL(raw.trim());
    return url.protocol === "https:" || url.protocol === "http:" ? url : null;
  } catch {
    return null;
  }
}

export function detectPlatformLabel(url: URL | null): string {
  if (!url) return "Genel";
  const host = url.hostname.replace(/\.+$/, "");
  const matches = (domain: string) => host === domain || host.endsWith(`.${domain}`);
  if (host === "youtu.be" || matches("youtube.com")) return "YouTube";
  if (matches("instagram.com")) return "Instagram";
  if (matches("x.com") || matches("twitter.com")) return "X (Twitter)";
  return "Genel";
}

export function historyUrlKey(url: URL): string {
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
  // Hash routers identify distinct media in the fragment. Plain anchors are cosmetic.
  const route = /^#!?\//.test(url.hash) ? url.hash : "";
  return `${url.protocol}//${hostname}${port}${url.pathname.replace(/\/+$/, "")}?${query.toString()}${route}`;
}

export function formatDuration(seconds: number): string {
  const minutes = Math.floor(seconds / 60);
  const parts = [minutes % 60, seconds % 60];
  if (minutes >= 60) parts.unshift(Math.floor(minutes / 60));
  return parts.map((part) => String(part).padStart(2, "0")).join(":");
}

export function schedulePreview<T>(load: () => Promise<T>, show: (value: T) => void) {
  let active = true;
  const timer = setTimeout(() => {
    void load().then((value) => {
      if (active) show(value);
    }).catch(() => {
      // Preview failures leave the download controls available.
    });
  }, 500);
  return () => {
    active = false;
    clearTimeout(timer);
  };
}
