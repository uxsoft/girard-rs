//! Opens URLs and files in the user's default app without blocking the UI:
//! launchers like `xdg-open` can wait for the app they start.

use std::ffi::OsStr;
use std::path::Path;

pub fn open_url(target: impl AsRef<OsStr>) {
    let target = target.as_ref().to_owned();
    crate::runtime::rt().spawn_blocking(move || {
        if let Err(err) = ::open::that_detached(&target) {
            tracing::warn!("open {}: {err}", target.to_string_lossy());
        }
    });
}

/// What [`reveal`] is called in menus.
pub const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else if cfg!(windows) {
    "Reveal in File Explorer"
} else {
    "Show in file manager"
};

/// Shows `path` selected in the system file manager; on Linux, which has no
/// common way to select it, opens the folder it is in.
pub fn reveal(path: &Path) {
    #[cfg(any(target_os = "macos", windows))]
    {
        let path = path.to_owned();
        crate::runtime::rt().spawn_blocking(move || {
            #[cfg(target_os = "macos")]
            let status = std::process::Command::new("open")
                .arg("-R")
                .arg(&path)
                .status();
            #[cfg(windows)]
            let status = std::process::Command::new("explorer")
                .arg(format!("/select,{}", path.display()))
                .status();
            if let Err(err) = status {
                tracing::warn!("reveal {}: {err}", path.display());
            }
        });
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    open_url(path.parent().unwrap_or(path));
}
