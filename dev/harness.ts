// Dev-only: run the real engine in a plain browser with generated demo photos.
// Query params override settings, e.g. ?maxPhotos=30&dropIntervalMinSecs=1
// ---- Deterministic simulation: ?simulate=SECONDS fast-forwards a virtual clock.
// Headless pages report document.hidden, which suspends rAF and throttles timers
// to ~1Hz, so screenshots need a synchronous virtual scheduler.
const simSeconds = Number(new URLSearchParams(location.search).get("simulate") ?? 0);
let simDone = simSeconds <= 0;
if (simSeconds > 0) {
  let now = 0;
  let nextId = 1;
  const raf = new Map<number, FrameRequestCallback>();
  let timers: { id: number; at: number; cb: () => void }[] = [];
  Object.defineProperty(document, "hidden", { get: () => false });
  performance.now = () => now;
  (window as any).requestAnimationFrame = (cb: FrameRequestCallback) => { const id = nextId++; raf.set(id, cb); return id; };
  (window as any).cancelAnimationFrame = (id: number) => raf.delete(id);
  (window as any).setTimeout = (cb: () => void, ms = 0) => { const id = nextId++; timers.push({ id, at: now + Math.max(0, ms), cb }); return id; };
  (window as any).clearTimeout = (id: number) => { timers = timers.filter((t) => t.id !== id); };
  // Microtask flush only: demo photo loads settle via promises, and staying off
  // the macrotask queue lets the whole run finish before the page's load event.
  const yieldReal = async () => { for (let i = 0; i < 8; i++) await Promise.resolve(); };
  (window as any).__simRun = (async () => {
    while (now < simSeconds * 1000) {
      now += 1000 / 60;
      const due = timers.filter((t) => t.at <= now).sort((a, b) => a.at - b.at);
      timers = timers.filter((t) => t.at > now);
      due.forEach((t) => t.cb());
      const cbs = [...raf.values()];
      raf.clear();
      cbs.forEach((cb) => cb(now));
      await yieldReal(); // lets promises (image loads) settle
    }
    simDone = true;
  })();
}
import { DEFAULT_SETTINGS, type Settings } from "../src/shared/types";
import { PileEngine } from "../src/saver/engine";
import { DemoSource } from "../src/saver/sources";

const q = new URLSearchParams(location.search);
const s: Settings = { ...DEFAULT_SETTINGS };
for (const [k, v] of q) if (k in s) (s as any)[k] = typeof (s as any)[k] === "number" ? Number(v) : typeof (s as any)[k] === "boolean" ? v === "true" : v;
// ?w=152&h=112 emulates the Control Panel preview box (headless windows have a minimum size).
if (q.has("w")) {
  const cv = document.getElementById("pile") as HTMLCanvasElement;
  cv.style.width = `${q.get("w")}px`;
  cv.style.height = `${q.get("h") ?? 112}px`;
}
// ?screens=N emulates N monitors side by side sharing one claim registry (like the
// Rust side does), each with its own copy of the same album.
const screens = Math.max(1, Number(q.get("screens") ?? 1));
const claims = new Map<string, number>();
const canvases: HTMLCanvasElement[] = [document.getElementById("pile") as HTMLCanvasElement];
if (screens > 1) {
  canvases[0].style.cssText = `position:fixed;top:0;left:0;width:${100 / screens}vw;height:100vh`;
  for (let i = 1; i < screens; i++) {
    const c = document.createElement("canvas");
    c.style.cssText = `position:fixed;top:0;left:${(100 / screens) * i}vw;width:${100 / screens}vw;height:100vh`;
    document.body.appendChild(c);
    canvases.push(c);
  }
}
const engines = canvases.map(
  (cv, i) =>
    new PileEngine(cv, new DemoSource(Number(q.get("photos") ?? 40)), s, {
      hint: q.get("hint"),
      lite: q.has("lite"),
      share:
        screens > 1
          ? {
              claim: async (id) => {
                const owner = claims.get(id);
                if (owner !== undefined && owner !== i) return false;
                claims.set(id, i);
                return true;
              },
              release: (id) => {
                if (claims.get(id) === i) claims.delete(id);
              },
              screens,
            }
          : undefined,
    }),
);
const engine = engines[0];
engines.forEach((e) => e.start());
// Worst cross-screen overlap seen, sampled every simulated frame.
let maxOverlap = 0;
if (screens > 1) {
  const sample = () => {
    const seen = new Map<string, number>();
    for (const e of engines) for (const p of (e as any).prints) seen.set(p.id, (seen.get(p.id) ?? 0) + 1);
    let dup = 0;
    for (const n of seen.values()) if (n > 1) dup++;
    maxOverlap = Math.max(maxOverlap, dup);
    if (!simDone) requestAnimationFrame(sample);
  };
  requestAnimationFrame(sample);
}
// Debug dump for headless runs (?dump=1): engine state as JSON in #stats.
if (q.has("dump")) {
  const d = document.createElement("pre");
  d.id = "dump";
  document.body.appendChild(d);
  const tick = () => {
    const e = engine as any;
    d.textContent = JSON.stringify({
      now: performance.now(),
      prints: e.prints.map((p: any) => ({ id: p.id, st: p.state, t0: Math.round(p.t0), w: Math.round(p.w) })),
      ready: e.ready.length, loading: e.loading, fails: e.loadFailures, initialFill: e.initialFill,
      W: e.W, H: e.H, dpr: e.dpr, iw: innerWidth, ih: innerHeight, cw: e.canvas.width, ch: e.canvas.height,
      nextDropAt: Math.round(e.nextDropAt), bare: e.field.bareFraction().toFixed(2),
      screens: engines.map((x: any) => ({
        live: x.prints.filter((p: any) => p.state !== "retire").length,
        total: x.prints.length,
        bare: x.field.bareFraction().toFixed(2),
        starved: x.starved,
      })),
      maxOverlap,
      claims: claims.size,
    });
    if (!simDone) window.setTimeout(tick, 250);
  };
  tick();
}

if ((window as any).__simRun) {
  await (window as any).__simRun;
  // Headless won't composite a canvas drawn under the virtual clock: show a snapshot.
  for (const cv of canvases) {
    const img = document.createElement("img");
    img.src = cv.toDataURL("image/png");
    const r = cv.getBoundingClientRect();
    img.style.cssText = `position:fixed;left:${r.left}px;top:0;width:${cv.clientWidth}px;height:${cv.clientHeight}px;z-index:1`;
    document.body.appendChild(img);
    await img.decode().catch(() => {});
  }
}

// Frame-time stats: proves we hold 60fps during drops.
const stats = document.getElementById("stats")!;
let last = performance.now(), worst = 0, frames = 0;
const loop = (t: number) => {
  worst = Math.max(worst, t - last); last = t; frames++;
  if (frames % 30 === 0) { stats.textContent = `visible=${engine.visibleIds().size} worstFrame=${worst.toFixed(1)}ms`; worst = 0; }
  requestAnimationFrame(loop);
};
if (q.has("stats")) requestAnimationFrame(loop); else stats.remove();

