// A single physical "print": photo + white border, baked once into sprites.

import type { Settings } from "../shared/types";

/** Transparent margin (device px) so rotated edges are antialiased by bilinear filtering. */
const EDGE_PAD = 2;
/** Shadow sprites are rendered at low resolution; upscaling makes them naturally soft. */
const SHADOW_RES = 0.25;

export type PrintState = "drop" | "rest" | "retire";

export interface PrintGeometry {
  /** Outer print size in CSS px (border included). */
  w: number;
  h: number;
  /** Photo area inside the border, CSS px. */
  innerW: number;
  innerH: number;
  border: number;
  bottomBorder: number;
}

/** Decide print dimensions for a photo with aspect `aspect` (w/h) at relative scale `s`. */
export function printGeometry(aspect: number, s: number, screenW: number, screenH: number, settings: Settings): PrintGeometry {
  // Area-equivalent sizing: portrait and landscape prints of the same "scale"
  // have the same visual weight.
  const side = s * Math.min(screenW, screenH);
  let innerW = side * Math.sqrt(aspect);
  let innerH = side / Math.sqrt(aspect);
  const fit = Math.min(1, (screenW * 0.82) / innerW, (screenH * 0.82) / innerH);
  innerW *= fit;
  innerH *= fit;
  const border = Math.max(settings.borderPct > 0 ? 2 : 0, (settings.borderPct / 100) * Math.min(innerW, innerH));
  const bottomBorder = settings.polaroidStyle ? border * 3.2 : border;
  return { w: innerW + 2 * border, h: innerH + border + bottomBorder, innerW, innerH, border, bottomBorder };
}

/** Pick a relative scale: a mix of hero, medium and small accent prints. */
export function pickScale(settings: Settings, rand: () => number): number {
  const { minScale: lo, maxScale: hi } = settings;
  const span = hi - lo;
  const r = rand();
  if (r < 0.18) return hi - span * 0.25 * rand(); // hero
  if (r < 0.7) return lo + span * (0.3 + 0.45 * rand()); // medium
  return lo + span * 0.3 * rand(); // accent
}

function makeCanvas(w: number, h: number): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = Math.max(1, Math.ceil(w));
  c.height = Math.max(1, Math.ceil(h));
  return c;
}

export class Print {
  // Placement (CSS px, radians). Centre of the print.
  x = 0;
  y = 0;
  rot = 0;
  state: PrintState = "drop";
  /** Animation clock (ms, performance.now()). */
  t0 = 0;
  dropMs = 1150;
  retireMs = 1600;
  // Drop start offset.
  fromDx = 0;
  fromDy = 0;
  fromRot = 0;

  readonly sprite: HTMLCanvasElement;
  readonly shadow: HTMLCanvasElement;
  /** Device px per CSS px inside the sprite. */
  private readonly k: number;

  constructor(
    readonly id: string,
    readonly geo: PrintGeometry,
    bitmap: ImageBitmap | HTMLCanvasElement,
    k: number,
  ) {
    this.k = k;
    this.sprite = Print.bakeSprite(geo, bitmap, k);
    this.shadow = Print.bakeShadow(geo);
  }

  get w() {
    return this.geo.w;
  }
  get h() {
    return this.geo.h;
  }

  /** Free GPU/CPU memory immediately (don't wait for GC). */
  dispose() {
    this.sprite.width = this.sprite.height = 0;
    this.shadow.width = this.shadow.height = 0;
  }

  private static bakeSprite(g: PrintGeometry, bitmap: ImageBitmap | HTMLCanvasElement, k: number): HTMLCanvasElement {
    const c = makeCanvas(g.w * k + 2 * EDGE_PAD, g.h * k + 2 * EDGE_PAD);
    const ctx = c.getContext("2d")!;
    ctx.translate(EDGE_PAD, EDGE_PAD);
    ctx.scale(k, k);

    // Paper: warm white with a barely-there gradient so it reads as a physical print.
    const paper = ctx.createLinearGradient(0, 0, g.w, g.h);
    paper.addColorStop(0, "#fdfcf9");
    paper.addColorStop(1, "#efece6");
    ctx.fillStyle = paper;
    ctx.fillRect(0, 0, g.w, g.h);

    // Photo.
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(bitmap, g.border, g.border, g.innerW, g.innerH);

    // Hairline where photo meets paper.
    ctx.strokeStyle = "rgba(0,0,0,0.16)";
    ctx.lineWidth = 1 / k;
    ctx.strokeRect(g.border + 0.5 / k, g.border + 0.5 / k, g.innerW - 1 / k, g.innerH - 1 / k);

    // Gentle gloss over the photo.
    const sheen = ctx.createLinearGradient(g.border, g.border, g.border + g.innerW * 0.7, g.border + g.innerH);
    sheen.addColorStop(0, "rgba(255,255,255,0.07)");
    sheen.addColorStop(0.45, "rgba(255,255,255,0)");
    ctx.fillStyle = sheen;
    ctx.fillRect(g.border, g.border, g.innerW, g.innerH);

    // Paper edge.
    ctx.strokeStyle = "rgba(0,0,0,0.10)";
    ctx.strokeRect(0.5 / k, 0.5 / k, g.w - 1 / k, g.h - 1 / k);
    return c;
  }

  /** Blurred dark rectangle at quarter resolution, drawn under the print. */
  private static bakeShadow(g: PrintGeometry): HTMLCanvasElement {
    const blur = Math.max(1.5, Math.min(g.w, g.h) * 0.05);
    const pad = blur * 2.5;
    const c = makeCanvas((g.w + 2 * pad) * SHADOW_RES, (g.h + 2 * pad) * SHADOW_RES);
    const ctx = c.getContext("2d")!;
    ctx.scale(SHADOW_RES, SHADOW_RES);
    // Filter radii ignore the context transform: express in canvas pixels.
    ctx.filter = `blur(${blur * SHADOW_RES}px)`;
    ctx.fillStyle = "rgba(0,0,0,1)";
    ctx.fillRect(pad, pad, g.w, g.h);
    if (ctx.filter === "none") {
      // `filter` unsupported: fall back to canvas shadow (same result, baked once).
      ctx.clearRect(0, 0, c.width / SHADOW_RES, c.height / SHADOW_RES);
      ctx.shadowColor = "black";
      ctx.shadowBlur = blur * SHADOW_RES;
      ctx.fillRect(pad, pad, g.w, g.h);
    }
    (c as HTMLCanvasElement & { pad?: number }).pad = pad;
    return c;
  }

  /** Width/height of the drawn sprite in CSS px (including edge padding). */
  spriteCss() {
    return { w: this.sprite.width / this.k, h: this.sprite.height / this.k, pad: EDGE_PAD / this.k };
  }

  shadowCss() {
    const pad = (this.shadow as HTMLCanvasElement & { pad?: number }).pad ?? 0;
    return { w: this.geo.w + 2 * pad, h: this.geo.h + 2 * pad };
  }
}

export { makeCanvas };
