// Photo sources for the engine: the real local cache, and a demo source used when
// the cache is empty (first run) and by the settings live preview.

import { convertFileSrc } from "@tauri-apps/api/core";
import type { PhotoInfo } from "../shared/types";
import { makeCanvas } from "./print";

export interface PhotoSource {
  /** Number of distinct photos available. */
  size(): number;
  /** Next photo to show, avoiding ones already visible on this monitor when possible. */
  next(visible: ReadonlySet<string>): PhotoInfo | null;
  /** Decode at (approximately) the requested pixel size. Null = unavailable (skip it). */
  load(photo: PhotoInfo, pxW: number, pxH: number): Promise<ImageBitmap | HTMLCanvasElement | null>;
  /** Report what was displayed (LRU bookkeeping). */
  shown?(id: string): void;
}

function shuffle<T>(a: T[]): T[] {
  for (let i = a.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [a[i], a[j]] = [a[j], a[i]];
  }
  return a;
}

/**
 * Shuffle-bag queue: every photo is shown once before any repeats, in an order
 * that is random per monitor (each window has its own bag).
 */
export class ShuffleBag {
  private photos: PhotoInfo[] = [];
  private bag: PhotoInfo[] = [];
  private recent: string[] = [];

  set(list: PhotoInfo[]) {
    const ids = new Set(list.map((p) => p.id));
    const known = new Set(this.photos.map((p) => p.id));
    this.photos = list.slice();
    // Keep the current order for existing photos; new arrivals go in at random
    // positions near the front so fresh uploads show up soon.
    this.bag = this.bag.filter((p) => ids.has(p.id));
    for (const p of list) {
      if (!known.has(p.id)) this.bag.splice(Math.floor(Math.random() * Math.min(this.bag.length + 1, 6)), 0, p);
    }
  }

  size() {
    return this.photos.length;
  }

  next(visible: ReadonlySet<string>): PhotoInfo | null {
    if (this.photos.length === 0) return null;
    const anyFree = this.photos.some((x) => !visible.has(x.id));
    for (let attempt = 0; attempt < this.photos.length + 1; attempt++) {
      if (this.bag.length === 0) {
        this.bag = shuffle(this.photos.slice());
        // Don't start the new round with something just shown.
        if (this.bag.length > 2 && this.recent.includes(this.bag[0].id)) this.bag.push(this.bag.shift()!);
      }
      const p = this.bag.shift()!;
      const tooRecent = this.recent.includes(p.id) && this.photos.length > this.recent.length;
      if ((visible.has(p.id) && anyFree) || (tooRecent && this.photos.length > visible.size + 1)) {
        this.bag.push(p);
        continue;
      }
      this.recent.push(p.id);
      if (this.recent.length > Math.min(8, Math.floor(this.photos.length / 2))) this.recent.shift();
      return p;
    }
    return this.photos.find((x) => !visible.has(x.id)) ?? this.photos[Math.floor(Math.random() * this.photos.length)];
  }
}

export class CacheSource implements PhotoSource {
  private bag = new ShuffleBag();
  private missing = new Set<string>();
  private shownIds: string[] = [];

  constructor(photos: PhotoInfo[], private onShown?: (ids: string[]) => void) {
    this.bag.set(photos);
  }

  setPhotos(photos: PhotoInfo[]) {
    this.bag.set(photos.filter((p) => !this.missing.has(p.id)));
  }

  size() {
    return this.bag.size();
  }

  next(visible: ReadonlySet<string>) {
    return this.bag.next(visible);
  }

  async load(photo: PhotoInfo, pxW: number, pxH: number) {
    try {
      const res = await fetch(convertFileSrc(photo.id, "photopile"));
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const blob = await res.blob();
      // Decode directly at display size: fast, and a fraction of the memory.
      const w = Math.max(1, Math.min(Math.round(pxW), photo.width));
      const h = Math.max(1, Math.min(Math.round(pxH), photo.height));
      return await createImageBitmap(blob, { resizeWidth: w, resizeHeight: h, resizeQuality: "high" });
    } catch (e) {
      console.warn(`photo ${photo.id} unavailable`, e);
      this.missing.add(photo.id);
      return null;
    }
  }

  shown(id: string) {
    this.shownIds.push(id);
    if (this.shownIds.length >= 10 && this.onShown) {
      this.onShown(this.shownIds.splice(0));
    }
  }

  flush() {
    if (this.shownIds.length && this.onShown) this.onShown(this.shownIds.splice(0));
  }
}

/** Generated placeholder "photos": soft gradients with simple shapes. */
export class DemoSource implements PhotoSource {
  private bag = new ShuffleBag();
  private static readonly PALETTES = [
    ["#f6d365", "#fda085"],
    ["#84fab0", "#8fd3f4"],
    ["#a18cd1", "#fbc2eb"],
    ["#fccb90", "#d57eeb"],
    ["#43e97b", "#38f9d7"],
    ["#fa709a", "#fee140"],
    ["#30cfd0", "#330867"],
    ["#5ee7df", "#b490ca"],
    ["#d299c2", "#fef9d7"],
    ["#89f7fe", "#66a6ff"],
    ["#fddb92", "#d1fdff"],
    ["#9890e3", "#b1f4cf"],
  ];

  constructor(count = 24) {
    const aspects = [4 / 3, 3 / 4, 1, 3 / 2, 2 / 3, 16 / 9];
    const photos: PhotoInfo[] = [];
    for (let i = 0; i < count; i++) {
      const a = aspects[i % aspects.length];
      photos.push({ id: `demo${i}`, width: Math.round(800 * Math.sqrt(a)), height: Math.round(800 / Math.sqrt(a)) });
    }
    this.bag.set(photos);
  }

  size() {
    return this.bag.size();
  }

  next(visible: ReadonlySet<string>) {
    return this.bag.next(visible);
  }

  async load(photo: PhotoInfo, pxW: number, pxH: number) {
    const i = parseInt(photo.id.slice(4), 10) || 0;
    const [c1, c2] = DemoSource.PALETTES[i % DemoSource.PALETTES.length];
    const c = makeCanvas(Math.min(pxW, 900), Math.min(pxH, 900));
    const ctx = c.getContext("2d")!;
    const g = ctx.createLinearGradient(0, 0, c.width, c.height);
    g.addColorStop(0, c1);
    g.addColorStop(1, c2);
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, c.width, c.height);
    // A sun and some hills: reads as "a photo" at a glance.
    ctx.fillStyle = "rgba(255,255,255,0.55)";
    ctx.beginPath();
    ctx.arc(c.width * (0.25 + (i % 3) * 0.2), c.height * 0.3, Math.min(c.width, c.height) * 0.11, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = "rgba(0,0,0,0.18)";
    ctx.beginPath();
    ctx.moveTo(0, c.height);
    for (let x = 0; x <= c.width; x += c.width / 8) {
      ctx.lineTo(x, c.height * (0.68 + 0.12 * Math.sin(x / c.width * 6 + i)));
    }
    ctx.lineTo(c.width, c.height);
    ctx.fill();
    return c;
  }
}
