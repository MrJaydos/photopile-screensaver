// Entry point for full-screen saver windows (one per monitor) and the /p preview.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { DEFAULT_SETTINGS, type PhotoInfo, type Settings, type WindowMode } from "../shared/types";
import { PileEngine } from "./engine";
import { CacheSource, DemoSource } from "./sources";

const EMPTY_HINT = "No photos yet — open PhotoPile Settings to add a Google Photos album or folder";

async function main() {
  const canvas = document.getElementById("pile") as HTMLCanvasElement;
  const [mode, settings, photos] = await Promise.all([
    invoke<WindowMode>("window_mode"),
    invoke<Settings>("get_settings").catch(() => DEFAULT_SETTINGS),
    invoke<PhotoInfo[]>("list_photos").catch(() => [] as PhotoInfo[]),
  ]);
  const lite = mode.mode === "preview";

  if (mode.mode === "saver") installExitHandlers(mode);

  const cache = new CacheSource(photos, (ids) => void invoke("mark_shown", { ids }).catch(() => {}));
  const empty = photos.length === 0;
  const engine = new PileEngine(canvas, empty ? new DemoSource() : cache, settings, {
    lite,
    hint: empty && !lite ? EMPTY_HINT : null,
    // Full-screen saver windows share one pool: never the same photo on two monitors.
    share:
      mode.mode === "saver"
        ? {
            claim: (id) => invoke<boolean>("claim_photo", { id }),
            release: (id) => void invoke("release_photo", { id }).catch(() => {}),
            screens: Math.max(1, mode.monitorCount),
          }
        : undefined,
  });
  engine.start();

  // Show the window once the first frame is on screen (avoids a white flash).
  requestAnimationFrame(() => requestAnimationFrame(() => void invoke("saver_ready").catch(() => {})));

  // Background sync found new/removed photos.
  await listen<PhotoInfo[]>("photos-changed", (e) => {
    const list = e.payload;
    if (list.length === 0) {
      engine.setSource(new DemoSource(), lite ? null : EMPTY_HINT);
      return;
    }
    const wasEmpty = cache.size() === 0;
    cache.setPhotos(list);
    if (wasEmpty) engine.setSource(cache, null);
  });
  await listen<Settings>("settings-changed", (e) => engine.updateSettings(e.payload));

  window.addEventListener("beforeunload", () => cache.flush());
}

/**
 * Any real input on any monitor ends the screensaver. Mouse movement must exceed
 * a small deadzone (desk vibration / sensor jitter), and input during the first
 * moments is ignored (Windows sends a synthetic move when windows appear).
 * The Rust side also watches the global cursor as a backstop.
 */
function installExitHandlers(mode: WindowMode) {
  const armedAt = performance.now() + mode.startupGraceMs;
  let origin: { x: number; y: number } | null = null;
  let exiting = false;
  const exit = (why: string) => {
    if (exiting || performance.now() < armedAt) return;
    exiting = true;
    console.info("exit:", why);
    void invoke("exit_saver");
  };

  window.addEventListener("mousemove", (e) => {
    if (performance.now() < armedAt || origin === null) {
      origin = { x: e.screenX, y: e.screenY };
      return;
    }
    const dist = Math.hypot(e.screenX - origin.x, e.screenY - origin.y);
    if (dist > mode.mouseDeadzonePx) exit("mouse move");
  });
  for (const type of ["mousedown", "pointerdown", "wheel", "touchstart", "keydown"] as const) {
    window.addEventListener(type, (e) => {
      e.preventDefault();
      exit(type);
    }, { passive: false });
  }
  window.addEventListener("contextmenu", (e) => e.preventDefault());
}

main().catch((e) => {
  console.error(e);
  // Still let Windows show the (black) window so input can dismiss it.
  void invoke("saver_ready").catch(() => {});
});
