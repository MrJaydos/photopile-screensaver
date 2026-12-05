// No console window on Windows in release builds (a console would flash when the
// screensaver starts).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod commands;
mod logger;
mod platform;
mod protocol;
mod updater;
mod windows_mgr;

fn main() {
    let mode = photopile_core::parse_args(std::env::args().skip(1));
    app::run(mode);
}
