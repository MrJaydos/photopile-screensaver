// Settings window (`/c`). Every change autosaves; the live preview runs the real
// collage engine with the values as you drag them.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { PileEngine } from "../saver/engine";
import { CacheSource, DemoSource } from "../saver/sources";
import { DEFAULT_SETTINGS, type PhotoInfo, type Settings, type Status, type SyncProgress, type SyncReport, type UpdateStatus } from "../shared/types";

const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
type Key = keyof Settings;

const NUMBER_FIELDS: Key[] = [
  "syncIntervalMinutes",
  "cacheLimitMb",
  "dropIntervalMinSecs",
  "dropIntervalMaxSecs",
  "maxPhotos",
  "minScale",
  "maxScale",
  "rotationDeg",
  "borderPct",
  "dimAfterMinutes",
];
const TEXT_FIELDS: Key[] = ["googleAlbumUrl", "localFolder", "backgroundColor"];
const BOOL_FIELDS: Key[] = ["polaroidStyle", "autoUpdate"];
/** Changing these changes print geometry: rebuild the preview pile. */
const GEOMETRY: Key[] = ["minScale", "maxScale", "rotationDeg", "borderPct", "polaroidStyle", "maxPhotos"];

let settings: Settings = { ...DEFAULT_SETTINGS };
let engine: PileEngine | null = null;
let cacheSource: CacheSource | null = null;

// ------------------------------------------------------------------ form <-> settings

function fill(s: Settings) {
  for (const k of [...NUMBER_FIELDS, ...TEXT_FIELDS]) {
    const el = $<HTMLInputElement | HTMLSelectElement>(k);
    const v = String(s[k]);
    if (el instanceof HTMLSelectElement && ![...el.options].some((o) => o.value === v)) {
      el.add(new Option(k === "cacheLimitMb" ? `${v} MB` : `${v} minutes`, v));
    }
    el.value = v;
  }
  for (const k of BOOL_FIELDS) $<HTMLInputElement>(k).checked = Boolean(s[k]);
  labels(s);
}

function read(): Settings {
  const s = { ...settings } as Record<Key, unknown>;
  for (const k of NUMBER_FIELDS) s[k] = Number($<HTMLInputElement>(k).value);
  for (const k of TEXT_FIELDS) s[k] = $<HTMLInputElement>(k).value.trim();
  for (const k of BOOL_FIELDS) s[k] = $<HTMLInputElement>(k).checked;
  const out = s as unknown as Settings;
  // Keep the dual sliders ordered.
  if (out.dropIntervalMaxSecs < out.dropIntervalMinSecs) out.dropIntervalMaxSecs = out.dropIntervalMinSecs;
  if (out.maxScale < out.minScale) out.maxScale = out.minScale;
  return out;
}

function labels(s: Settings) {
  const sec = (v: number) => `${v % 1 ? v.toFixed(1) : v}s`;
  $("intervalOut").textContent =
    s.dropIntervalMinSecs === s.dropIntervalMaxSecs ? sec(s.dropIntervalMinSecs) : `${sec(s.dropIntervalMinSecs)} – ${sec(s.dropIntervalMaxSecs)}`;
  $("maxPhotosOut").textContent = String(s.maxPhotos);
  $("scaleOut").textContent = `${Math.round(s.minScale * 100)}% – ${Math.round(s.maxScale * 100)}%`;
  $("rotationOut").textContent = `±${s.rotationDeg}°`;
  $("borderOut").textContent = s.borderPct ? `${s.borderPct}%` : "none";
}

// ------------------------------------------------------------------ saving

let saveTimer: number | undefined;
let rebuildTimer: number | undefined;

function onInput(e: Event) {
  const key = (e.target as HTMLElement).id as Key;
  const next = read();
  // Mirror ordering fixes back into the sliders.
  if (key === "dropIntervalMinSecs" || key === "dropIntervalMaxSecs" || key === "minScale" || key === "maxScale") fill(next);
  labels(next);
  const geometryChanged = GEOMETRY.some((k) => next[k] !== settings[k]);
  settings = next;
  engine?.updateSettings(settings, false);
  if (geometryChanged) {
    clearTimeout(rebuildTimer);
    rebuildTimer = window.setTimeout(() => engine?.updateSettings(settings, true), 350);
  }
  clearTimeout(saveTimer);
  saveTimer = window.setTimeout(save, 500);
}

async function save(): Promise<void> {
  clearTimeout(saveTimer);
  try {
    settings = await invoke<Settings>("save_settings", { settings: read() });
    flash("Saved");
  } catch (e) {
    flash(`Not saved: ${e}`, true);
  }
}

function flash(text: string, error = false) {
  const el = $("saved");
  el.textContent = error ? text : `✓ ${text}`;
  el.style.color = error ? "var(--danger)" : "";
  el.style.opacity = "1";
  window.setTimeout(() => (el.style.opacity = "0"), 1800);
}

// ------------------------------------------------------------------ sync

let syncing = false;

async function syncNow() {
  const btn = $<HTMLButtonElement>("syncBtn");
  if (syncing) {
    btn.disabled = true;
    btn.textContent = "Cancelling…";
    await invoke("cancel_sync").catch(() => {});
    return;
  }
  const url = $<HTMLInputElement>("googleAlbumUrl").value.trim();
  if (url && !/^(https?:\/\/)?(photos\.app\.goo\.gl|goo\.gl|photos\.google\.com)\//i.test(url)) {
    showSync("err", "That doesn't look like a Google Photos shared-album link (photos.app.goo.gl/… or photos.google.com/share/…).");
    return;
  }
  if (!url && !$<HTMLInputElement>("localFolder").value.trim()) {
    showSync("err", "Paste a shared album link or choose a local folder first.");
    return;
  }
  syncing = true;
  btn.textContent = "Cancel";
  await save();
  showSync("busy", "Contacting Google Photos…");
  try {
    const r = await invoke<SyncReport>("sync_now");
    showReport(r);
  } catch (e) {
    showSync("err", String(e));
  } finally {
    syncing = false;
    btn.disabled = false;
    btn.textContent = "Test & Sync Now";
    void refreshStatus();
  }
}

function showSync(kind: "busy" | "ok" | "err", msg: string, frac?: number) {
  $("syncBox").hidden = false;
  const bar = $("syncBar");
  const progress = bar.parentElement!;
  progress.classList.toggle("indeterminate", kind === "busy" && frac === undefined);
  bar.style.width = kind === "busy" ? (frac === undefined ? "" : `${Math.round(frac * 100)}%`) : "100%";
  progress.style.visibility = kind === "err" ? "hidden" : "visible";
  const m = $("syncMsg");
  m.textContent = msg;
  m.className = `sync-msg ${kind === "err" ? "err" : "ok"}`;
  if (kind !== "ok") $("syncErrors").replaceChildren();
}

function showReport(r: SyncReport) {
  const parts: string[] = [];
  if (r.albumTitle !== null || r.albumPhotos > 0) {
    parts.push(`Found ${r.albumPhotos} photo${r.albumPhotos === 1 ? "" : "s"}${r.albumTitle ? ` in “${r.albumTitle}”` : " in the album"}`);
  }
  if (r.localPhotos) parts.push(`${r.localPhotos} in the local folder`);
  const added = r.downloaded + r.imported;
  parts.push(added ? `${added} new downloaded` : "everything already cached");
  if (r.removed) parts.push(`${r.removed} removed`);
  if (r.videosSkipped) parts.push(`${r.videosSkipped} video${r.videosSkipped === 1 ? "" : "s"} skipped`);
  const googleFailed = r.errors.some((e) => e.startsWith("Google Photos:"));
  showSync(googleFailed && r.localPhotos === 0 ? "err" : "ok", parts.join(" · ") + ".");
  const list = $("syncErrors");
  list.replaceChildren(...r.errors.slice(0, 6).map((e) => Object.assign(document.createElement("li"), { textContent: e })));
}

// ------------------------------------------------------------------ status & preview

async function refreshStatus() {
  const st = await invoke<Status>("get_status");
  const limit = settings.cacheLimitMb * 1024 * 1024;
  $("cacheBar").style.width = `${Math.min(100, (st.cacheBytes / limit) * 100)}%`;
  const mb = (b: number) => (b >= 1024 ** 3 ? `${(b / 1024 ** 3).toFixed(2)} GB` : `${Math.round(b / 1024 ** 2)} MB`);
  const last = st.sync.lastSuccess ? `Last synced ${new Date(st.sync.lastSuccess * 1000).toLocaleString()}.` : "Never synced.";
  $("cacheText").textContent = `${st.photoCount} photos · ${mb(st.cacheBytes)} of ${mb(limit)} used. ${last}`;
  $("version").textContent = `PhotoPile ${st.version} · cache: ${st.cacheDir}`;
  $<HTMLButtonElement>("installBtn").hidden = st.platform !== "windows";
}

async function setupPreview() {
  const photos = await invoke<PhotoInfo[]>("list_photos").catch(() => [] as PhotoInfo[]);
  const canvas = $<HTMLCanvasElement>("preview");
  cacheSource = new CacheSource(photos);
  const source = photos.length ? cacheSource : new DemoSource();
  engine = new PileEngine(canvas, source, settings, {});
  engine.start();
  previewNote(photos.length);
}

function previewNote(count: number) {
  $("previewNote").textContent = count
    ? `Showing your ${count} cached photo${count === 1 ? "" : "s"}. Each monitor gets its own random pile.`
    : "Showing sample prints. Add an album or folder to see your photos.";
}

function onPhotosChanged(list: PhotoInfo[]) {
  if (!engine || !cacheSource) return;
  const wasEmpty = cacheSource.size() === 0;
  cacheSource.setPhotos(list);
  if (list.length === 0) engine.setSource(new DemoSource());
  else if (wasEmpty) engine.setSource(cacheSource);
  previewNote(list.length);
  void refreshStatus();
}

// ------------------------------------------------------------------ actions

function action(msg: string, error = false) {
  const el = $("actionMsg");
  el.textContent = msg;
  el.style.color = error ? "var(--danger)" : "";
}

async function wire() {
  for (const k of [...NUMBER_FIELDS, ...TEXT_FIELDS, ...BOOL_FIELDS]) {
    const el = $(k);
    el.addEventListener("input", onInput);
    el.addEventListener("change", onInput);
  }
  $("googleAlbumUrl").addEventListener("keydown", (e) => {
    if ((e as KeyboardEvent).key === "Enter") void syncNow();
  });
  $("syncBtn").addEventListener("click", () => void syncNow());

  $("browseBtn").addEventListener("click", async () => {
    const dir = await open({ directory: true, multiple: false, title: "Choose a folder of photos" });
    if (typeof dir === "string") {
      $<HTMLInputElement>("localFolder").value = dir;
      $("localFolder").dispatchEvent(new Event("change"));
    }
  });

  $("updateBtn").addEventListener("click", async () => {
    const btn = $<HTMLButtonElement>("updateBtn");
    const msg = $("updateMsg");
    btn.disabled = true;
    msg.textContent = "Checking GitHub…";
    const r = await invoke<UpdateStatus>("check_for_updates").catch((e) => ({ state: "error", message: String(e) }) as UpdateStatus);
    msg.textContent =
      r.state === "upToDate" ? `You're on the latest version (${r.version}).`
      : r.state === "updated" ? `Updated to ${r.version}. Close and reopen Settings to use it; the screensaver picks it up next time it starts.`
      : r.state === "localBuild" ? `This is a build you made yourself, so it doesn't update itself. The latest release is ${r.latest}.`
      : `Couldn't check for updates: ${r.message}`;
    btn.disabled = false;
  });

  $("openCacheBtn").addEventListener("click", () => void invoke("open_cache_folder").catch((e) => action(String(e), true)));
  $("clearCacheBtn").addEventListener("click", async () => {
    if (!confirm("Delete all cached photos? They will be downloaded again on the next sync.")) return;
    try {
      await invoke("clear_cache");
      action("Cache cleared.");
    } catch (e) {
      action(String(e), true);
    }
    void refreshStatus();
  });

  $("fullscreenBtn").addEventListener("click", async () => {
    await save();
    try {
      await invoke("preview_fullscreen");
      action("Move the mouse or press any key to exit the preview.");
    } catch (e) {
      action(`Couldn't start the preview: ${e}`, true);
    }
  });

  $("installBtn").addEventListener("click", async () => {
    await save();
    const btn = $<HTMLButtonElement>("installBtn");
    btn.disabled = true;
    try {
      const path = await invoke<string>("install_screensaver");
      action(`Installed as your screensaver (${path}). Windows' Screen Saver Settings is open so you can set the wait time.`);
    } catch (e) {
      action(`Install failed: ${e}`, true);
    } finally {
      btn.disabled = false;
    }
  });

  $("resetBtn").addEventListener("click", () => {
    const keep = { googleAlbumUrl: settings.googleAlbumUrl, localFolder: settings.localFolder, cacheLimitMb: settings.cacheLimitMb, syncIntervalMinutes: settings.syncIntervalMinutes, autoUpdate: settings.autoUpdate };
    settings = { ...DEFAULT_SETTINGS, ...keep };
    fill(settings);
    engine?.updateSettings(settings, true);
    void save();
  });

  await listen<SyncProgress>("sync-progress", (e) => {
    const p = e.payload;
    if (p.phase === "done") return;
    showSync("busy", p.message, p.total > 0 ? p.done / p.total : undefined);
  });
  await listen<PhotoInfo[]>("photos-changed", (e) => onPhotosChanged(e.payload));

  // Flush a pending save if the window is closed mid-debounce.
  window.addEventListener("beforeunload", () => {
    if (saveTimer !== undefined) void invoke("save_settings", { settings: read() });
  });
}

async function main() {
  settings = await invoke<Settings>("get_settings").catch(() => ({ ...DEFAULT_SETTINGS }));
  fill(settings);
  await wire();
  await setupPreview();
  await refreshStatus();
  const st = await invoke<Status>("get_status");
  if (st.sync.lastReport && (settings.googleAlbumUrl || settings.localFolder)) showReport(st.sync.lastReport);
}

main().catch((e) => {
  console.error(e);
  action(`Settings failed to load: ${e}`, true);
});
