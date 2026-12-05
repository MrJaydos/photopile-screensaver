//! PhotoPile core: everything that is not windowing.
//!
//! This crate has no Tauri or OS-specific dependencies, so it is shared verbatim
//! by the Windows `.scr` build today and the macOS `.saver` build in Phase 2.

pub mod cache;
pub mod cli;
pub mod google;
pub mod imaging;
pub mod settings;
pub mod sync;
pub mod update;
pub mod util;

pub use cache::{Cache, PhotoInfo};
pub use cli::{parse_args, Mode};
pub use settings::Settings;
pub use sync::{run_sync, SyncOptions, SyncProgress, SyncReport, SyncState};

/// Re-exported so the app crate can hold a client without a second reqwest version.
pub use reqwest;
