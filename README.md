# PhotoPile Screensaver

A native Windows 11 screensaver (Tauri v2: Rust + TypeScript/Canvas) that tosses your photos onto a table as a scattered pile of white-bordered prints. Each monitor gets its own pile. Photos come from a **Google Photos shared album** (no API key) and/or a **local folder**, and are cached on disk so it works offline.

## Download
Grab `PhotoPile.scr` from the [latest release](../../releases/latest), then right-click it and choose **Install**. It isn't code-signed, so SmartScreen may warn you: click **More info**, then **Run anyway**.

## Updates
Release builds (v0.2.0 and later) check GitHub about once a day. When there's a newer release, they download it, verify it against the release's `PhotoPile.scr.sha256`, and swap it in place. The next launch uses it. You can turn this off or check now under **Settings → Updates**. Builds you make yourself never replace themselves.

## Releasing
Push a version tag and GitHub Actions builds the `.scr` on Windows and publishes a release:
```bash
git tag v0.2.0 && git push origin v0.2.0
```
To build without releasing, run **Build .scr** manually from the Actions tab and download the artifact.

## Build & install (on Windows)
```powershell
winget install OpenJS.NodeJS.LTS Rustlang.Rustup Microsoft.VisualStudio.2022.BuildTools  # once; choose "Desktop development with C++"
.\build-scr.ps1            # -> dist-scr\PhotoPile.scr
.\build-scr.ps1 -Install   # also set it as your screensaver (per-user, no admin)
```
You can also install from the app: Settings, then **Install to Windows**.

`PhotoPile.scr /s` runs the screensaver (so does no args), `/c` opens Settings, and `/p <HWND>` draws the Control Panel preview.

## Layout
| Path | What |
|---|---|
| `crates/photopile-core` | Platform-neutral core (CLI parsing, settings, Google scraper, EXIF/resize, LRU cache, sync) with no Tauri dependency. Reused as-is for macOS later. |
| `src-tauri` | Windows-per-monitor manager, input watchdog, `photopile://` cache protocol, preview re-parenting, registry install |
| `src/saver` | Collage engine (`engine.ts`, `print.ts`, `layout.ts`, `sources.ts`) |
| `src/settings` | Settings UI with live preview |
| `dev/harness.html` | Runs the engine in a browser: `?simulate=60&dump=1` (deterministic). Add `&screens=2` to emulate two monitors; it reports `maxOverlap` (photos duplicated across screens) |

## Dev (WSL/Linux)
```bash
. scripts/linux-test-env.sh && cargo test -p photopile-core   # 26 unit tests
./scripts/check-windows.sh                                   # type-check the Windows build
npm run build                                                # tsc + vite
```
Data lives in `%APPDATA%\com.photopile.screensaver\settings.json` and `%LOCALAPPDATA%\com.photopile.screensaver\` (`photo-cache\`, `photopile.log`).

See `mistakes.md` for every pitfall hit so far.
