use std::process::Command;

/// Run git in the repo root; None if git or the repo is unavailable (e.g. a source zip).
fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).current_dir("..").output().ok()?;
    let s = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

fn main() {
    // Version shown in Settings and the log: "v0.2.0 (abc1234, 2026-12-05)".
    // Release builds pass the tag in PHOTOPILE_VERSION; local builds use Cargo's version.
    let release = std::env::var("PHOTOPILE_VERSION").ok().filter(|v| !v.is_empty());
    // Only release builds update themselves; a local build is never replaced.
    println!("cargo:rustc-env=PHOTOPILE_RELEASE={}", release.as_deref().unwrap_or(""));
    let version = release.unwrap_or_else(|| format!("v{}", std::env::var("CARGO_PKG_VERSION").unwrap()));
    let build = match (git(&["rev-parse", "--short", "HEAD"]), git(&["log", "-1", "--format=%cs"])) {
        (Some(hash), Some(date)) => format!("{version} ({hash}, {date})"),
        _ => version,
    };
    println!("cargo:rustc-env=PHOTOPILE_BUILD={build}");
    println!("cargo:rerun-if-env-changed=PHOTOPILE_VERSION");
    for p in ["../.git/HEAD", "../.git/refs/heads", "../.git/packed-refs"] {
        println!("cargo:rerun-if-changed={p}");
    }
    tauri_build::build()
}
