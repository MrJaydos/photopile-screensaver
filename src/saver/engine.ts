// The scattered photo-pile collage engine (Canvas 2D).
//
// Performance model:
// * Every print is baked once into a sprite (+ a low-res soft shadow sprite).
//   A frame is just 2 drawImage calls per print with a single setTransform each,
//   which a GPU-backed canvas does in well under a millisecond for ~30 prints.
// * Rendering is on demand: the rAF loop runs only while something animates
//   (a drop, a retirement, the dimmer). Between drops the GPU is idle.
// * Memory is flat: the pile never exceeds `maxPhotos`; retired prints release
//   their sprites immediately, and photos are decoded at display size.

import type { Settings } from "../shared/types";
import { CoverageField } from "./layout";
import { Print, makeCanvas, pickScale, printGeometry } from "./print";
import type { PhotoSource } from "./sources";

export interface EngineOptions {
  /** Preview / embedded mode: fewer photos, capped DPR. */
  lite?: boolean;
  /** Optional text shown softly over the pile (e.g. "add photos in Settings"). */
  hint?: string | null;
  /**
   * Multi-monitor de-duplication. `claim` reserves a photo for this window and
   * resolves false if another monitor is already showing it; `release` hands it
   * back once it has left the pile. `screens` is how many monitors share the pool.
   */
  share?: {
    claim(id: string): Promise<boolean>;
    release(id: string): void;
    screens: number;
  };
}

/** How long a photo another monitor refused us stays off our candidate list. */
const TAKEN_MS = 15_000;

const easeOutCubic = (t: number) => 1 - Math.pow(1 - t, 3);
const easeInOutQuad = (t: number) => (t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2);
const clamp01 = (t: number) => (t < 0 ? 0 : t > 1 ? 1 : t);
const DIM_RAMP_MS = 90_000;
const INITIAL_DROP_GAP_MS = 140;

export class PileEngine {
  private readonly ctx: CanvasRenderingContext2D;
  private W = 0;
  private H = 0;
  private dpr = 1;
  private prints: Print[] = [];
  private ready: Print[] = [];
  private loading = 0;
  private loadFailures = 0;
  /** Photo ids currently being claimed/decoded for this window. */
  private inflight = new Set<string>();
  /** Photos another monitor is showing (id -> expiry). */
  private taken = new Map<string, number>();
  /** True when every photo is in use somewhere, so nothing new can be dropped. */
  private starved = false;
  private field!: CoverageField;
  private bg: HTMLCanvasElement | null = null;
  private generation = 0;

  private initialFill = true;
  private lastInitialDrop = 0;
  private nextDropAt = 0;
  private startedAt = performance.now();
  private dim = 0;
  private paused = false;
  private running = false;
  private rafId = 0;
  private idleTimer: number | undefined;
  private hintPos = { x: 0.5, y: 0.9 };
  private readonly onResize = () => this.resize();
  private readonly onVisibility = () => (document.hidden ? this.halt() : this.wake());

  constructor(
    private readonly canvas: HTMLCanvasElement,
    private source: PhotoSource,
    private settings: Settings,
    private readonly opts: EngineOptions = {},
  ) {
    const ctx = canvas.getContext("2d", { alpha: false, desynchronized: false });
    if (!ctx) throw new Error("2D canvas unavailable");
    this.ctx = ctx;
    this.resize();
  }

  // ---------------------------------------------------------------- public API

  start() {
    if (this.running) return;
    this.running = true;
    this.startedAt = performance.now();
    window.addEventListener("resize", this.onResize);
    document.addEventListener("visibilitychange", this.onVisibility);
    this.ensurePreload();
    this.wake();
  }

  stop() {
    this.running = false;
    this.halt();
    window.removeEventListener("resize", this.onResize);
    document.removeEventListener("visibilitychange", this.onVisibility);
  }

  /** Visible + queued photo ids. */
  visibleIds(): Set<string> {
    const ids = new Set([...this.prints, ...this.ready].map((p) => p.id));
    for (const id of this.inflight) ids.add(id);
    return ids;
  }

  /** Dispose a print and, in multi-monitor mode, give its photo back. */
  private discard(p: Print) {
    p.dispose();
    this.opts.share?.release(p.id);
  }

  setSource(source: PhotoSource, hint: string | null = null) {
    this.source = source;
    this.opts.hint = hint;
    this.loadFailures = 0;
    // Drop anything preloaded from the old source; the pile itself retires naturally.
    this.ready.forEach((p) => this.discard(p));
    this.ready = [];
    this.generation++;
    this.loading = 0;
    if (this.prints.length === 0) this.initialFill = true;
    this.ensurePreload();
    this.wake();
  }

  /** New settings. Geometry changes apply to new prints; colour applies now. */
  updateSettings(s: Settings, rebuild = false) {
    const bgChanged = s.backgroundColor !== this.settings.backgroundColor;
    this.settings = s;
    if (bgChanged) this.bg = this.makeBackground();
    if (rebuild) this.reset();
    this.nextDropAt = Math.min(this.nextDropAt, performance.now() + this.interval());
    this.wake();
  }

  /** Throw away the whole pile and start a fresh initial fill. */
  reset() {
    this.generation++;
    [...this.prints, ...this.ready].forEach((p) => this.discard(p));
    this.prints = [];
    this.ready = [];
    this.loading = 0;
    this.loadFailures = 0;
    this.field = new CoverageField(this.W, this.H);
    this.initialFill = true;
    this.startedAt = performance.now();
    this.dim = 0;
    this.paused = false;
    this.ensurePreload();
    this.wake();
  }

  // ---------------------------------------------------------------- sizing

  private resize() {
    const w = Math.max(1, this.canvas.clientWidth || window.innerWidth);
    const h = Math.max(1, this.canvas.clientHeight || window.innerHeight);
    const maxDpr = this.opts.lite ? 1 : 3;
    const dpr = Math.min(maxDpr, window.devicePixelRatio || 1);
    if (w === this.W && h === this.H && dpr === this.dpr && this.field) return;
    this.W = w;
    this.H = h;
    this.dpr = dpr;
    this.canvas.width = Math.round(w * dpr);
    this.canvas.height = Math.round(h * dpr);
    this.bg = this.makeBackground();
    // Rebuild coverage for the prints already on the table.
    this.field = new CoverageField(w, h);
    for (const p of this.prints) {
      p.x = Math.min(Math.max(p.x, 0), w);
      p.y = Math.min(Math.max(p.y, 0), h);
      if (p.state !== "retire") this.field.add({ cx: p.x, cy: p.y, w: p.w, h: p.h, rot: p.rot });
    }
    this.wake();
  }

  private makeBackground(): HTMLCanvasElement {
    const c = makeCanvas(this.W * this.dpr, this.H * this.dpr);
    const ctx = c.getContext("2d")!;
    ctx.fillStyle = this.settings.backgroundColor;
    ctx.fillRect(0, 0, c.width, c.height);
    // Soft pool of light in the middle, darker edges: a table under a lamp.
    const r = Math.hypot(c.width, c.height) / 2;
    const g = ctx.createRadialGradient(c.width / 2, c.height * 0.45, r * 0.05, c.width / 2, c.height / 2, r);
    g.addColorStop(0, "rgba(255,255,255,0.07)");
    g.addColorStop(0.55, "rgba(0,0,0,0)");
    g.addColorStop(1, "rgba(0,0,0,0.5)");
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, c.width, c.height);
    // Fine grain: dithers the gradient (no banding) and reads as a surface.
    const n = makeCanvas(128, 128);
    const nctx = n.getContext("2d")!;
    const img = nctx.createImageData(128, 128);
    for (let i = 0; i < img.data.length; i += 4) {
      const v = Math.random() * 255;
      img.data[i] = img.data[i + 1] = img.data[i + 2] = v;
      img.data[i + 3] = 10;
    }
    nctx.putImageData(img, 0, 0);
    ctx.fillStyle = ctx.createPattern(n, "repeat")!;
    ctx.fillRect(0, 0, c.width, c.height);
    return c;
  }

  // ---------------------------------------------------------------- scheduling

  private effectiveMax(): number {
    const max = this.opts.lite ? Math.min(this.settings.maxPhotos, 14) : this.settings.maxPhotos;
    const pool = this.source.size();
    if (pool === 0) return 0;
    const share = this.opts.share;
    if (share) {
      // No duplicates anywhere: each monitor gets its share of the pool, minus a
      // little headroom for prints that are fading out or preloading.
      return Math.max(1, Math.min(max, Math.floor(pool / Math.max(1, share.screens)) - 3));
    }
    // With only a handful of photos, allow a couple of copies each, not 26.
    return Math.max(1, Math.min(max, Math.max(pool * 2, 6)));
  }

  private interval(): number {
    const { dropIntervalMinSecs: a, dropIntervalMaxSecs: b } = this.settings;
    return (a + Math.random() * Math.max(0, b - a)) * 1000 * (this.opts.lite ? 0.6 : 1);
  }

  private isAnimating(): boolean {
    if (this.initialFill && (this.ready.length > 0 || this.loading > 0)) return true;
    if (this.dim > 0 && this.dim < 1) return true;
    return this.prints.some((p) => p.state !== "rest");
  }

  /** Make sure a frame is coming. */
  wake() {
    if (!this.running || document.hidden || this.rafId) return;
    if (this.idleTimer !== undefined) {
      clearTimeout(this.idleTimer);
      this.idleTimer = undefined;
    }
    this.rafId = requestAnimationFrame(this.frame);
  }

  private halt() {
    if (this.rafId) cancelAnimationFrame(this.rafId);
    this.rafId = 0;
    if (this.idleTimer !== undefined) clearTimeout(this.idleTimer);
    this.idleTimer = undefined;
  }

  private frame = (now: number) => {
    this.rafId = 0;
    this.update(now);
    this.draw(now);
    if (!this.running) return;
    if (this.isAnimating()) {
      this.rafId = requestAnimationFrame(this.frame);
    } else {
      // Idle until the next scheduled event (drop or dimmer start).
      let wait = this.paused ? Infinity : this.nextDropAt - now;
      const dimAfter = this.settings.dimAfterMinutes * 60_000;
      if (dimAfter > 0 && this.dim < 1) wait = Math.min(wait, this.startedAt + dimAfter - now);
      if (Number.isFinite(wait)) {
        this.idleTimer = window.setTimeout(() => {
          this.idleTimer = undefined;
          this.wake();
        }, Math.max(16, wait));
      }
    }
  };

  // ---------------------------------------------------------------- lifecycle

  private ensurePreload() {
    if (!this.running) return;
    const want = this.initialFill ? 5 : 2;
    const max = this.effectiveMax();
    while (this.ready.length + this.loading < want && this.loadFailures < 20 && max > 0) {
      if (!this.initialFill && this.ready.length + this.loading >= 2) break;
      if (this.initialFill && this.prints.length + this.ready.length + this.loading >= max) break;
      if (!this.loadOne()) break;
    }
  }

  /** Start loading one photo. Returns false if the source has nothing. */
  private loadOne(): boolean {
    const now = performance.now();
    const exclude = this.visibleIds();
    for (const [id, until] of this.taken) {
      if (until <= now) this.taken.delete(id);
      else exclude.add(id);
    }
    const photo = this.source.next(exclude);
    if (!photo) return false;
    if (this.opts.share && exclude.has(photo.id)) {
      // Every photo is already on a screen somewhere: don't duplicate one.
      this.starved = true;
      return false;
    }
    const aspect = photo.width / Math.max(1, photo.height);
    const geo = printGeometry(aspect, pickScale(this.settings, Math.random), this.W, this.H, this.settings);
    // Sprite resolution: device pixels, but never upscale beyond the source photo.
    const k = Math.max(0.5, Math.min(this.dpr, photo.width / geo.innerW));
    const gen = this.generation;
    const share = this.opts.share;
    this.loading++;
    this.inflight.add(photo.id);
    const done = () => {
      this.loading--;
      this.inflight.delete(photo.id);
    };
    (share ? share.claim(photo.id).catch(() => true) : Promise.resolve(true))
      .then(async (ok) => {
        if (gen !== this.generation) {
          if (ok) share?.release(photo.id);
          return;
        }
        if (!ok) {
          // Another monitor has it: try a different photo.
          done();
          this.taken.set(photo.id, performance.now() + TAKEN_MS);
          this.ensurePreload();
          this.wake();
          return;
        }
        const bmp = await this.source.load(photo, geo.innerW * k, geo.innerH * k);
        if (gen !== this.generation) {
          if (bmp && "close" in bmp) bmp.close();
          share?.release(photo.id);
          return;
        }
        done();
        if (!bmp) {
          this.loadFailures++;
          share?.release(photo.id);
        } else {
          this.loadFailures = 0;
          this.starved = false;
          this.ready.push(new Print(photo.id, geo, bmp, k));
          if ("close" in bmp) bmp.close();
        }
        this.ensurePreload();
        this.wake();
      })
      .catch(() => {
        if (gen === this.generation) {
          done();
          this.loadFailures++;
        }
        share?.release(photo.id);
      });
    return true;
  }

  private place(p: Print, now: number, quick: boolean) {
    const maxRot = (this.settings.rotationDeg * Math.PI) / 180;
    p.rot = (Math.random() * 2 - 1) * maxRot;
    const { x, y } = this.field.pick(p.w, p.h, p.rot, Math.random);
    p.x = x;
    p.y = y;
    this.field.decay();
    this.field.add({ cx: x, cy: y, w: p.w, h: p.h, rot: p.rot });
    // Tossed in from slightly off to one side, higher up, with extra spin.
    const ang = Math.random() * Math.PI * 2;
    const dist = Math.min(this.W, this.H) * (0.08 + Math.random() * 0.12);
    p.fromDx = Math.cos(ang) * dist;
    p.fromDy = Math.sin(ang) * dist - dist * 0.4;
    p.fromRot = p.rot + (Math.random() - 0.5) * 0.7;
    p.dropMs = quick ? 750 : 1250;
    p.state = "drop";
    p.t0 = now;
    this.prints.push(p);
    this.source.shown?.(p.id);
    // Move the hint (if any) so nothing sits still on an OLED.
    this.hintPos = { x: 0.3 + Math.random() * 0.4, y: 0.12 + Math.random() * 0.76 };
  }

  private update(now: number) {
    // Dimmer.
    const dimAfter = this.settings.dimAfterMinutes * 60_000;
    this.dim = dimAfter > 0 ? clamp01((now - this.startedAt - dimAfter) / DIM_RAMP_MS) : 0;
    this.paused = this.dim >= 1;

    // Drops.
    if (!this.paused) {
      if (this.initialFill) {
        if (this.ready.length && now - this.lastInitialDrop >= INITIAL_DROP_GAP_MS) {
          this.place(this.ready.shift()!, now, true);
          this.lastInitialDrop = now;
        }
        const max = this.effectiveMax();
        const covered = this.field.bareFraction() < 0.025;
        const exhausted = this.starved && this.ready.length === 0 && this.loading === 0;
        if (this.prints.length >= max || (covered && this.prints.length >= Math.min(max, 8)) || this.loadFailures >= 20 || exhausted) {
          this.initialFill = false;
          this.nextDropAt = now + this.interval();
        }
      } else if (now >= this.nextDropAt) {
        if (this.ready.length) {
          this.place(this.ready.shift()!, now, false);
          this.nextDropAt = now + this.interval();
        } else if (this.starved && this.loading === 0) {
          // Every photo is in use on some monitor. Retire our oldest print so the
          // pile keeps changing (and the photo becomes free for another screen).
          const oldest = this.prints.find((p) => p.state === "rest");
          if (oldest) {
            oldest.state = "retire";
            oldest.t0 = now;
            this.field.remove({ cx: oldest.x, cy: oldest.y, w: oldest.w, h: oldest.h, rot: oldest.rot });
          }
          this.nextDropAt = now + this.interval();
        } else {
          this.nextDropAt = now + 500; // still decoding: try again shortly
        }
      }
    }

    // Retire the oldest prints beyond the limit (they are at the bottom of the pile).
    const max = this.effectiveMax();
    let live = this.prints.filter((p) => p.state !== "retire").length;
    for (const p of this.prints) {
      if (live <= max) break;
      if (p.state === "rest") {
        p.state = "retire";
        p.t0 = now;
        this.field.remove({ cx: p.x, cy: p.y, w: p.w, h: p.h, rot: p.rot });
        live--;
      }
    }

    // Advance states, drop finished retirements.
    const keep: Print[] = [];
    for (const p of this.prints) {
      if (p.state === "drop" && now - p.t0 >= p.dropMs) p.state = "rest";
      if (p.state === "retire" && now - p.t0 >= p.retireMs) {
        this.discard(p);
        continue;
      }
      keep.push(p);
    }
    this.prints = keep;
    this.ensurePreload();
  }

  // ---------------------------------------------------------------- drawing

  private draw(now: number) {
    const ctx = this.ctx;
    const d = this.dpr;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.globalAlpha = 1;
    if (this.bg) ctx.drawImage(this.bg, 0, 0);
    if (this.dim >= 1) {
      ctx.fillStyle = "#000";
      ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
      return;
    }

    const unit = Math.min(this.W, this.H) / 1080; // shadow offsets scale with the screen
    for (const p of this.prints) {
      let x = p.x;
      let y = p.y;
      let rot = p.rot;
      let scale = 1;
      let alpha = 1;
      let lift = 0;
      if (p.state === "drop") {
        const t = clamp01((now - p.t0) / p.dropMs);
        const e = easeOutCubic(t);
        lift = 1 - e;
        x += p.fromDx * lift;
        y += p.fromDy * lift;
        rot = p.fromRot + (p.rot - p.fromRot) * e;
        // In the air it's bigger (closer); a tiny squash as it lands.
        scale = 1 + 0.3 * lift - (t > 0.72 ? 0.012 * Math.sin(((t - 0.72) / 0.28) * Math.PI) : 0);
        alpha = clamp01(t / 0.22);
      } else if (p.state === "retire") {
        const t = clamp01((now - p.t0) / p.retireMs);
        alpha = 1 - easeInOutQuad(t);
        scale = 1 - 0.03 * t;
      }
      if (alpha <= 0) continue;

      const cos = Math.cos(rot);
      const sin = Math.sin(rot);

      // Shadow: offset grows (and softens) while the print is in the air.
      const sh = p.shadowCss();
      const ss = scale * (1 + 0.08 * lift);
      const sdx = (3 + 30 * lift) * unit;
      const sdy = (7 + 46 * lift) * unit;
      ctx.globalAlpha = alpha * (0.62 - 0.3 * lift);
      ctx.setTransform(d * cos * ss, d * sin * ss, -d * sin * ss, d * cos * ss, d * (x + sdx), d * (y + sdy));
      ctx.drawImage(p.shadow, -sh.w / 2, -sh.h / 2, sh.w, sh.h);

      // Print.
      const sp = p.spriteCss();
      ctx.globalAlpha = alpha;
      ctx.setTransform(d * cos * scale, d * sin * scale, -d * sin * scale, d * cos * scale, d * x, d * y);
      ctx.drawImage(p.sprite, -sp.w / 2, -sp.h / 2, sp.w, sp.h);
    }

    ctx.setTransform(d, 0, 0, d, 0, 0);
    if (this.opts.hint) this.drawHint(this.opts.hint);
    if (this.dim > 0) {
      ctx.globalAlpha = easeInOutQuad(this.dim);
      ctx.fillStyle = "#000";
      ctx.fillRect(0, 0, this.W, this.H);
    }
    ctx.globalAlpha = 1;
  }

  private drawHint(text: string) {
    const ctx = this.ctx;
    const size = Math.max(11, Math.min(this.W, this.H) * 0.024);
    ctx.font = `500 ${size}px "Segoe UI", system-ui, sans-serif`;
    const w = ctx.measureText(text).width + size * 1.6;
    const h = size * 2.2;
    const x = Math.min(Math.max(this.hintPos.x * this.W - w / 2, 8), this.W - w - 8);
    const y = Math.min(Math.max(this.hintPos.y * this.H - h / 2, 8), this.H - h - 8);
    ctx.globalAlpha = 0.78;
    ctx.fillStyle = "rgba(10,10,14,0.85)";
    ctx.beginPath();
    ctx.roundRect(x, y, w, h, h / 2);
    ctx.fill();
    ctx.globalAlpha = 1;
    ctx.fillStyle = "#f2f2f2";
    ctx.textBaseline = "middle";
    ctx.textAlign = "center";
    ctx.fillText(text, x + w / 2, y + h / 2);
  }
}
