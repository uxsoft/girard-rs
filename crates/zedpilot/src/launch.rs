//! Opens URLs and files in the user's default app without blocking the UI:
//! launchers like `xdg-open` can wait for the app they start.

use std::ffi::OsStr;

pub fn open_url(target: impl AsRef<OsStr>) {
    let target = target.as_ref().to_owned();
    crate::runtime::rt().spawn_blocking(move || {
        if let Err(err) = ::open::that_detached(&target) {
            tracing::warn!("open {}: {err}", target.to_string_lossy());
        }
    });
}
