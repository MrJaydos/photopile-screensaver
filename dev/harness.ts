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
const engine = new PileEngine(document.getElementById("pile") as HTMLCanvasElement, new DemoSource(Number(q.get("photos") ?? 40)), s, { hint: q.get("hint"), lite: q.has("lite") });
engine.start();
if ((window as any).__simRun) {
  await (window as any).__simRun;
  // Headless won't composite a canvas drawn under the virtual clock: show a snapshot.
  const cv = document.getElementById("pile") as HTMLCanvasElement;
  const img = document.createElement("img");
  img.src = cv.toDataURL("image/png");
  img.style.cssText = `position:fixed;left:0;top:0;width:${cv.clientWidth}px;height:${cv.clientHeight}px;z-index:1`;
  document.body.appendChild(img);
  await img.decode().catch(() => {});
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
    });
    if (!simDone) window.setTimeout(tick, 250);
  };
  tick();
}
