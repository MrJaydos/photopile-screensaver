//! OS-specific glue. Everything Windows-only lives in `win`; other platforms get
//! harmless fallbacks so the crate builds everywhere (macOS `.saver` is Phase 2).

use std::path::{Path, PathBuf};

/// Returns false if another instance already holds `name`.
pub fn acquire_single_instance(name: &str) -> bool {
    #[cfg(windows)]
    {
        win::acquire_mutex(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        true
    }
}

/// Last-resort error display when the webview can't even start.
pub fn fatal_message(title: &str, text: &str) {
    #[cfg(windows)]
    win::message_box(title, text);
    #[cfg(not(windows))]
    eprintln!("{title}: {text}");
}

/// Open a folder in the platform file manager.
pub fn open_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let cmd = "explorer";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    std::process::Command::new(cmd).arg(path).spawn().map(|_| ())
}

/// Install this executable as the user's screensaver. Returns the installed path.
pub fn install_screensaver() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        win::install()
    }
    #[cfg(not(windows))]
    {
        Err("Installing is only supported on Windows (macOS .saver support is coming in Phase 2).".into())
    }
}

#[cfg(windows)]
pub mod win {
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, RECT};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowLongPtrW, IsWindow, MessageBoxW, SetParent, SetWindowLongPtrW, SetWindowPos,
        SystemParametersInfoW, GWL_STYLE, MB_ICONERROR, MB_OK, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        SPI_SETSCREENSAVEACTIVE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, WS_CAPTION, WS_CHILD,
        WS_POPUP, WS_THICKFRAME,
    };

    fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
        s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn hwnd(v: isize) -> HWND {
        v as HWND
    }

    pub fn acquire_mutex(name: &str) -> bool {
        let name = wide(format!("Local\\{name}"));
        // The handle is intentionally leaked: it must live as long as the process.
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if h.is_null() {
            return true; // can't tell; don't block the saver
        }
        let last = unsafe { GetLastError() };
        last != ERROR_ALREADY_EXISTS
    }

    pub fn message_box(title: &str, text: &str) {
        let (t, m) = (wide(title), wide(text));
        unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR) };
    }

    pub fn is_window(h: isize) -> bool {
        unsafe { IsWindow(hwnd(h)) != 0 }
    }

    /// Re-parent `child` into `parent` as a WS_CHILD filling its client area.
    /// Returns the client size.
    pub fn embed_as_child(child: isize, parent: isize) -> Result<(u32, u32), String> {
        unsafe {
            let mut rc: RECT = std::mem::zeroed();
            if GetClientRect(hwnd(parent), &mut rc) == 0 {
                return Err("GetClientRect(parent) failed".into());
            }
            let (w, h) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
            let style = GetWindowLongPtrW(hwnd(child), GWL_STYLE) as u32;
            let style = (style & !(WS_POPUP | WS_CAPTION | WS_THICKFRAME)) | WS_CHILD;
            SetWindowLongPtrW(hwnd(child), GWL_STYLE, style as isize);
            if SetParent(hwnd(child), hwnd(parent)).is_null() {
                return Err(format!("SetParent failed (error {})", GetLastError()));
            }
            SetWindowPos(hwnd(child), std::ptr::null_mut(), 0, 0, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            Ok((w as u32, h as u32))
        }
    }

    /// 8.3 short path (no spaces): the `SCRNSAVE.EXE` value is passed to the
    /// legacy launcher, which mishandles paths with spaces.
    fn short_path(p: &Path) -> PathBuf {
        let w = wide(p);
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 || n >= buf.len() {
            return p.to_path_buf();
        }
        PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]))
    }

    /// Per-user install (no admin rights needed):
    /// copy to `%LOCALAPPDATA%\PhotoPile\PhotoPile.scr` and point
    /// `HKCU\Control Panel\Desktop\SCRNSAVE.EXE` at it.
    pub fn install() -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let base = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
        let dir = PathBuf::from(base).join("PhotoPile");
        std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        let target = dir.join("PhotoPile.scr");
        let same = std::fs::canonicalize(&exe).ok() == std::fs::canonicalize(&target).ok();
        if !same {
            std::fs::copy(&exe, &target).map_err(|e| {
                format!("copy to {} failed: {e} (is the screensaver running from there right now?)", target.display())
            })?;
        }

        let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let (desktop, _) = hkcu.create_subkey(r"Control Panel\Desktop").map_err(|e| e.to_string())?;
        let launch = short_path(&target);
        desktop.set_value("SCRNSAVE.EXE", &launch.to_string_lossy().to_string()).map_err(|e| e.to_string())?;
        desktop.set_value("ScreenSaveActive", &"1").map_err(|e| e.to_string())?;
        if desktop.get_value::<String, _>("ScreenSaveTimeOut").is_err() {
            desktop.set_value("ScreenSaveTimeOut", &"600").map_err(|e| e.to_string())?;
        }
        unsafe {
            SystemParametersInfoW(SPI_SETSCREENSAVEACTIVE, 1, std::ptr::null_mut(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE);
        }
        // Show the familiar dialog so the user can adjust the timeout.
        let _ = std::process::Command::new("control.exe").arg("desk.cpl,,@screensaver").spawn();
        Ok(target)
    }
}
