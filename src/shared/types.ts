// Mirrors of the Rust types (serde camelCase).

export interface Settings {
  googleAlbumUrl: string;
  localFolder: string;
  syncIntervalMinutes: number;
  cacheLimitMb: number;
  dropIntervalMinSecs: number;
  dropIntervalMaxSecs: number;
  maxPhotos: number;
  minScale: number;
  maxScale: number;
  rotationDeg: number;
  borderPct: number;
  polaroidStyle: boolean;
  backgroundColor: string;
  dimAfterMinutes: number;
  autoUpdate: boolean;
}

export const DEFAULT_SETTINGS: Settings = {
  googleAlbumUrl: "",
  localFolder: "",
  syncIntervalMinutes: 15,
  cacheLimitMb: 1024,
  dropIntervalMinSecs: 4,
  dropIntervalMaxSecs: 8,
  maxPhotos: 26,
  minScale: 0.24,
  maxScale: 0.52,
  rotationDeg: 14,
  borderPct: 4,
  polaroidStyle: true,
  backgroundColor: "#1d1f24",
  dimAfterMinutes: 0,
  autoUpdate: true,
};

export type UpdateStatus =
  | { state: "upToDate"; version: string }
  | { state: "updated"; version: string }
  | { state: "localBuild"; latest: string; url: string }
  | { state: "error"; message: string };

export interface PhotoInfo {
  id: string;
  width: number;
  height: number;
}

export interface SyncProgress {
  phase: "fetching" | "downloading" | "importing" | "pruning" | "done";
  done: number;
  total: number;
  message: string;
}

export interface SyncReport {
  albumTitle: string | null;
  albumPhotos: number;
  videosSkipped: number;
  localPhotos: number;
  downloaded: number;
  imported: number;
  removed: number;
  evicted: number;
  failed: number;
  cacheFull: boolean;
  totalCached: number;
  cacheBytes: number;
  errors: string[];
  finishedAt: number;
  changed: boolean;
}

export interface SyncState {
  lastAttempt: number;
  lastSuccess: number;
  lastReport: SyncReport | null;
}

export interface Status {
  photoCount: number;
  cacheBytes: number;
  cacheDir: string;
  sync: SyncState;
  syncing: boolean;
  platform: string;
  version: string;
}

export interface WindowMode {
  mode: "saver" | "preview" | "settings";
  monitorIndex: number;
  monitorCount: number;
  mouseDeadzonePx: number;
  startupGraceMs: number;
}
