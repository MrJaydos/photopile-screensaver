// Spatial distribution for new prints.
//
// The screen is divided into a coarse grid. Two quantities are tracked per cell:
//   heat     – recency: bumped when a print lands on the cell, decays every drop.
//   coverage – how many live prints currently cover the cell (exact count).
// A new print samples candidate centres and takes the one whose footprint is the
// coldest and covers the most bare table, so drops wander around the screen and
// gaps left by retired prints are filled first.

export interface Rect {
  cx: number;
  cy: number;
  w: number;
  h: number;
  rot: number;
}

export class CoverageField {
  readonly cols: number;
  readonly rows: number;
  private readonly cw: number;
  private readonly ch: number;
  private heat: Float32Array;
  private coverage: Int16Array;

  constructor(readonly width: number, readonly height: number) {
    const target = Math.max(40, Math.min(width, height) / 7);
    this.cols = Math.max(4, Math.round(width / target));
    this.rows = Math.max(3, Math.round(height / target));
    this.cw = width / this.cols;
    this.ch = height / this.rows;
    this.heat = new Float32Array(this.cols * this.rows);
    this.coverage = new Int16Array(this.cols * this.rows);
  }

  /** Cells under the (rotated) rect, approximated by its rotated-corner bounding box shrunk a little. */
  private cells(r: Rect, visit: (i: number) => void): number {
    const cos = Math.abs(Math.cos(r.rot));
    const sin = Math.abs(Math.sin(r.rot));
    // Shrink so the corner triangles of a rotated print don't count as covered.
    const bw = (r.w * cos + r.h * sin) * 0.82;
    const bh = (r.w * sin + r.h * cos) * 0.82;
    const x0 = Math.floor((r.cx - bw / 2) / this.cw);
    const x1 = Math.floor((r.cx + bw / 2) / this.cw);
    const y0 = Math.floor((r.cy - bh / 2) / this.ch);
    const y1 = Math.floor((r.cy + bh / 2) / this.ch);
    let total = 0;
    for (let y = y0; y <= y1; y++) {
      for (let x = x0; x <= x1; x++) {
        total++;
        if (x >= 0 && y >= 0 && x < this.cols && y < this.rows) visit(y * this.cols + x);
      }
    }
    return total;
  }

  add(r: Rect) {
    this.cells(r, (i) => {
      this.heat[i] += 1;
      this.coverage[i] += 1;
    });
  }

  remove(r: Rect) {
    this.cells(r, (i) => {
      this.coverage[i] = Math.max(0, this.coverage[i] - 1);
    });
  }

  /** Called once per drop: old placements fade from memory. */
  decay(factor = 0.82) {
    for (let i = 0; i < this.heat.length; i++) this.heat[i] *= factor;
  }

  /** Fraction of the screen not covered by any print. */
  bareFraction(): number {
    let bare = 0;
    for (let i = 0; i < this.coverage.length; i++) if (this.coverage[i] === 0) bare++;
    return bare / this.coverage.length;
  }

  /** Lower is better. */
  private score(r: Rect): number {
    let heat = 0;
    let bare = 0;
    let inside = 0;
    const total = this.cells(r, (i) => {
      inside++;
      heat += this.heat[i];
      if (this.coverage[i] === 0) bare++;
    });
    if (inside === 0) return Infinity;
    const offscreen = 1 - inside / total;
    return heat / inside - 2.2 * (bare / inside) + 3 * offscreen * offscreen + 0.6 * offscreen;
  }

  /** Choose a centre for a w×h print rotated by `rot`. */
  pick(w: number, h: number, rot: number, rand: () => number, samples = 32): { x: number; y: number } {
    // Allow prints to hang over the edge a little (like a real table) but keep
    // their centres comfortably on screen.
    const mx = Math.min(w * 0.18, this.width * 0.08);
    const my = Math.min(h * 0.18, this.height * 0.08);
    let best = { x: this.width / 2, y: this.height / 2 };
    let bestScore = Infinity;
    for (let i = 0; i < samples; i++) {
      const x = -mx + w / 2 + rand() * Math.max(1, this.width - w + 2 * mx);
      const y = -my + h / 2 + rand() * Math.max(1, this.height - h + 2 * my);
      // Small jitter keeps it organic rather than strictly optimal.
      const s = this.score({ cx: x, cy: y, w, h, rot }) + rand() * 0.15;
      if (s < bestScore) {
        bestScore = s;
        best = { x, y };
      }
    }
    return best;
  }
}
