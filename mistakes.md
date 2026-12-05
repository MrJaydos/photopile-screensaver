# mistakes.md — PhotoPile Screensaver error log

Every build error, OS quirk, scraping/API failure or logic bug that was hit **and resolved**
gets an entry here. Read this file before any major architectural change.

Format:

```
## <n>. <short title>
- **Date/Step:**
- **What Happened:**
- **Root Cause:**
- **Fix Applied:**
```

---

## 1. No Rust toolchain / no root in the dev environment
- **Date/Step:** 2026-12-04 / Phase 0 (environment setup)
- **What Happened:** `cargo`/`rustc` were not found in WSL, and the Windows host had neither Rust nor the MSVC Build Tools. `sudo` requires an interactive password, so `apt install` (webkit2gtk, clang, lld, mingw) was not possible.
- **Root Cause:** Fresh machine; development happens inside WSL2 while the target is native Windows.
- **Fix Applied:** Installed rustup user-level (`~/.cargo`, no root) with the `x86_64-pc-windows-msvc` target, and verify each phase with `cargo check --target x86_64-pc-windows-msvc` (type-checks the real Windows code paths without needing a linker). Final `.scr` binaries are produced on Windows by `build-scr.ps1`, which installs/uses the MSVC toolchain there.

## 2. `openssl-sys` build failure on Linux test builds
- **Date/Step:** 2026-12-04 / Phase 4 (core crate unit tests on WSL)
- **What Happened:** `cargo test -p photopile-core` failed: "Could not find directory of OpenSSL installation … The pkg-config command could not be found."
- **Root Cause:** `reqwest` with `native-tls` uses OpenSSL on Linux. `libssl-dev` was installed, but `pkg-config` was not (and can't be installed without sudo), so `openssl-sys` couldn't locate it. (Windows uses SChannel and macOS uses Security.framework, so this only affects Linux dev/test builds.)
- **Fix Applied:** Added `scripts/linux-test-env.sh`, which exports `OPENSSL_LIB_DIR=/usr/lib/x86_64-linux-gnu` and `OPENSSL_INCLUDE_DIR=/usr/include`. Source it before running `cargo test` on Linux.

## 3. reqwest 0.13 feature split: `RequestBuilder::query` missing
- **Date/Step:** 2026-12-04 / Phase 4 (Google batchexecute pagination)
- **What Happened:** `no method named 'query' found for struct RequestBuilder`, plus cascading `!`-type and unsized-`str` errors.
- **Root Cause:** reqwest 0.13 moved `.query()` behind a new opt-in `query` cargo feature (like `form`). Because `default-features = false` was set for native-tls, it wasn't enabled. reqwest 0.13 also made **rustls (aws-lc-rs) the default TLS**, which needs cmake and a C toolchain.
- **Fix Applied:** Set reqwest features explicitly: `["native-tls", "charset", "http2", "form", "query", "gzip"]`. Lesson: with reqwest ≥0.13, always list `query`/`form`/`json` explicitly and keep `default-features = false`.

## 4. Headless Edge screenshots of the engine were blank or frozen mid-animation
- **Date/Step:** 2026-12-04 / Phase 3 (visual verification of the collage engine)
- **What Happened:** Screenshots showed only the table, or a single half-transparent print frozen mid-drop. It looked like an engine bug: "only one photo, semi-transparent".
- **Root Cause:** This was the test setup, not the engine. Headless Chromium reports `document.hidden` and starves `requestAnimationFrame`/timers (about 1 Hz). `--screenshot`/`--dump-dom` fire at the load event (`--timeout` is only an upper bound). Under a patched virtual clock the canvas is never composited, so captures came out black.
- **Fix Applied:** `dev/harness.html?simulate=N` drives the real engine with a synchronous virtual clock (patched `performance.now`/rAF/`setTimeout`, microtask flushes between frames, top-level `await` so it finishes before `load`), then copies the canvas into an `<img>` for capture. Engine state is dumped with `&dump=1`. Verified: initial fill reaches 0% bare table in ~1.5s, then drops every 4–8s, and the pile stays at 26 live prints plus 1 retiring over 5 simulated minutes. **Don't debug engine behaviour from naive headless screenshots.**

## 5. Preview-size prints had oversized fixed margins
- **Date/Step:** 2026-12-04 / Phase 3 (`/p` preview at 152×112)
- **What Happened:** At Control Panel preview size the Polaroid bottom margin (`border + 6px`) and the 6px minimum shadow blur swamped ~40px prints. The first preview screenshot also showed slivers because headless windows enforce a minimum size, which produced a 492×20 viewport.
- **Root Cause:** Absolute pixel minimums in the print geometry; the minimum size of headless windows.
- **Fix Applied:** All print geometry is now proportional (bottom = 3.2 × border, shadow blur min 1.5px). The harness takes `?w=152&h=112&lite=1` to size the canvas element directly.

## 6. `cargo check --target x86_64-pc-windows-msvc` panics in tauri-winres (`NotAttempted("llvm-rc")`)
- **Date/Step:** 2026-12-04 / Phase 2 verification
- **What Happened:** Tauri's build script couldn't embed the Windows resource (icon/manifest) on a Linux host.
- **Root Cause:** `embed-resource` needs `llvm-rc` for MSVC targets on non-Windows hosts, and it isn't installed (no sudo).
- **Fix Applied:** `scripts/check-windows.sh` points `RC` at a stub that identifies as llvm-rc and writes an empty output. That's enough for `cargo check`, which never links. Real builds use rc.exe via `build-scr.ps1`.

## 7. Plain `cargo build` produces a *dev* binary
- **Date/Step:** 2026-12-04 / Phase 5 packaging
- **What Happened:** The build script output showed `cargo:rustc-cfg=dev`.
- **Root Cause:** In Tauri v2, assets are only embedded when `tauri/custom-protocol` is enabled, and the Tauri CLI adds it. Without it, the exe loads `devUrl` (localhost:1420).
- **Fix Applied:** `build-scr.ps1` always runs `npx tauri build --no-bundle`.

## 8. windows-sys: `unsafe { f() } != X` as a tail expression fails to parse
- **Date/Step:** 2026-12-04 / Phase 2
- **What Happened:** "expected expression, found `!=`" in `platform.rs`.
- **Root Cause:** A block expression at statement position is parsed as a statement, so the following `!=` has no left operand.
- **Fix Applied:** Bind the result to a variable first: `let last = unsafe { GetLastError() }; last != ERROR_ALREADY_EXISTS`.

## 9. `cargo not found` right after installing Rust on Windows
- **Date/Step:** 2026-12-05 / first real Windows build
- **What Happened:** `build-scr.ps1` threw "cargo not found" even though `%USERPROFILE%\.cargo\bin\cargo.exe` existed.
- **Root Cause:** rustup adds `.cargo\bin` to the user PATH, but terminals that were already open don't pick up the change.
- **Fix Applied:** `build-scr.ps1` now adds `%USERPROFILE%\.cargo\bin` to PATH for its own session when cargo is missing but installed there.

## 10. Killed sync left the cache locked; no way to cancel a sync
- **Date/Step:** 2026-12-05 / first real use on Windows
- **What Happened:** A wrong album link started a long sync that couldn't be stopped. After `taskkill`, every new sync still reported "already running".
- **Root Cause:** `SyncLock` was a plain `sync.lock` file that was only deleted in `Drop`. A killed process never runs `Drop`, and a leftover file only counted as stale after 20 minutes. Sync also had no cancel path, and changing the source didn't stop the old sync.
- **Fix Applied:** `SyncLock` now holds an OS file lock (`File::try_lock`), which the OS releases when the process dies, so a leftover file is harmless. `SyncOptions.cancel` aborts the album fetch and the download/import loops. The Sync button becomes **Cancel** while a sync runs. `save_settings` cancels a running sync when the album URL or folder changes, and `sync_now` waits up to 5s for a cancelled sync to finish. Lesson: never rely on `Drop` for cross-process cleanup; use OS-owned locks.

## 11. Reinstall failed: installed `.scr` locked by a running instance
- **Date/Step:** 2026-12-05 / reinstall after the sync fix
- **What Happened:** `build-scr.ps1 -Install` failed: "The process cannot access the file …\PhotoPile\PhotoPile.scr because it is being used by another process."
- **Root Cause:** Windows locks a running executable. The previous install was still running, typically as the `/p` preview inside the open Screen Saver Settings dialog, or as the settings window.
- **Fix Applied:** First attempt: stop `PhotoPile` processes matching the install path. That didn't work: Windows launches the saver through its 8.3 short path (`PHOTOP~1.SCR`), so the name and path didn't match. Final fix: delete the old file, and if it's locked, rename it to `PhotoPile.scr.old-<timestamp>` (Windows allows renaming a running exe) before copying. Leftovers are removed on the next install.
