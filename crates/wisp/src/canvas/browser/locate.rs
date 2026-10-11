//! Finds a Chromium-family browser to run: `WISP_BROWSER_PATH`, then an
//! installed Chrome, Chromium, Brave or Edge, then a Chrome for Testing that
//! Wisp downloaded.

use std::path::{Path, PathBuf};

/// Overrides the browser Wisp runs.
pub const ENV: &str = "WISP_BROWSER_PATH";

/// Command names of Chromium-family browsers on Linux, in order of preference.
const LINUX_COMMANDS: [&str; 8] = [
    "google-chrome-stable",
    "google-chrome",
    "chromium",
    "chromium-browser",
    "brave",
    "brave-browser",
    "microsoft-edge-stable",
    "microsoft-edge",
];

/// App bundles on macOS, in order of preference.
const MAC_APPS: [(&str, &str); 4] = [
    ("Google Chrome.app", "Google Chrome"),
    ("Chromium.app", "Chromium"),
    ("Brave Browser.app", "Brave Browser"),
    ("Microsoft Edge.app", "Microsoft Edge"),
];

/// The browser to run, if there is one.
pub fn find() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(ENV).filter(|p| !p.is_empty()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    installed()
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| super::download::installed(&super::browser_dir()))
}

/// Where installed browsers would be, most preferred first.
fn installed() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if cfg!(target_os = "macos") {
        let home = dirs::home_dir().unwrap_or_default();
        for dir in [PathBuf::from("/Applications"), home.join("Applications")] {
            paths.extend(mac_binaries(&dir));
        }
    } else if cfg!(windows) {
        let roots = ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from);
        for root in roots {
            paths.push(root.join(r"Google\Chrome\Application\chrome.exe"));
            paths.push(root.join(r"Chromium\Application\chrome.exe"));
            paths.push(root.join(r"BraveSoftware\Brave-Browser\Application\brave.exe"));
            paths.push(root.join(r"Microsoft\Edge\Application\msedge.exe"));
        }
    } else {
        let dirs = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .unwrap_or_default();
        paths.extend(linux_binaries(&dirs));
    }
    paths
}

fn mac_binaries(applications: &Path) -> Vec<PathBuf> {
    MAC_APPS
        .iter()
        .map(|(app, binary)| applications.join(app).join("Contents/MacOS").join(binary))
        .collect()
}

/// Each command in each of `dirs` (PATH), then in the usual system folders a
/// GUI app's PATH may lack.
fn linux_binaries(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let extra = [
        "/usr/bin",
        "/usr/local/bin",
        "/snap/bin",
        "/var/lib/flatpak/exports/bin",
    ]
    .map(PathBuf::from);
    LINUX_COMMANDS
        .iter()
        .flat_map(|name| dirs.iter().chain(extra.iter()).map(move |d| d.join(name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn chrome_is_preferred_and_path_comes_first() {
        let dirs = [PathBuf::from("/a"), PathBuf::from("/b")];
        let paths = linux_binaries(&dirs);
        assert_eq!(paths[0], Path::new("/a/google-chrome-stable"));
        assert_eq!(paths[1], Path::new("/b/google-chrome-stable"));
        assert_eq!(paths[2], Path::new("/usr/bin/google-chrome-stable"));
        let brave = paths.iter().position(|p| p.ends_with("brave")).unwrap();
        let chromium = paths.iter().position(|p| p.ends_with("chromium")).unwrap();
        assert!(chromium < brave);
    }

    #[::core::prelude::v1::test]
    fn mac_apps_point_at_their_binaries() {
        let paths = mac_binaries(Path::new("/Applications"));
        assert_eq!(
            paths[0],
            Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        );
        assert_eq!(paths.len(), 4);
    }
}
