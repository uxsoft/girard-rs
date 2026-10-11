//! Downloads Chrome for Testing when no Chromium-family browser is
//! installed: the Stable build for this platform, unpacked under
//! `<data>/browser/chrome-for-testing/<version>/`.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::StreamExt as _;
use serde::Deserialize;

const VERSIONS_URL: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const DIR: &str = "chrome-for-testing";

/// Chrome for Testing's name for this platform, if it has a build for it.
pub fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux64"),
        ("macos", "aarch64") => Some("mac-arm64"),
        ("macos", "x86_64") => Some("mac-x64"),
        ("windows", "x86_64") => Some("win64"),
        ("windows", "x86") => Some("win32"),
        _ => None,
    }
}

/// The browser inside an unpacked build for `platform`.
fn binary(version_dir: &Path, platform: &str) -> PathBuf {
    let root = version_dir.join(format!("chrome-{platform}"));
    match platform {
        "mac-arm64" | "mac-x64" => {
            root.join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
        }
        "win64" | "win32" => root.join("chrome.exe"),
        _ => root.join("chrome"),
    }
}

/// The newest downloaded build's browser, if there is one.
pub fn installed(browser_dir: &Path) -> Option<PathBuf> {
    let platform = platform()?;
    let mut versions: Vec<(Vec<u32>, PathBuf)> = std::fs::read_dir(browser_dir.join(DIR))
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = parse_version(&name)?;
            Some((version, entry.path()))
        })
        .collect();
    versions.sort();
    versions
        .into_iter()
        .rev()
        .map(|(_, dir)| binary(&dir, platform))
        .find(|p| p.is_file())
}

fn parse_version(name: &str) -> Option<Vec<u32>> {
    name.split('.').map(|part| part.parse().ok()).collect()
}

#[derive(Deserialize)]
struct Versions {
    channels: std::collections::HashMap<String, Channel>,
}

#[derive(Deserialize)]
struct Channel {
    version: String,
    downloads: std::collections::HashMap<String, Vec<Download>>,
}

#[derive(Deserialize)]
struct Download {
    platform: String,
    url: String,
}

/// The Stable version and the URL of its `chrome` archive for `platform`.
fn stable_download(json: &[u8], platform: &str) -> Result<(String, String)> {
    let versions: Versions = serde_json::from_slice(json).context("reading the version list")?;
    let stable = versions
        .channels
        .get("Stable")
        .ok_or_else(|| anyhow!("the version list has no Stable channel"))?;
    let url = stable
        .downloads
        .get("chrome")
        .into_iter()
        .flatten()
        .find(|d| d.platform == platform)
        .map(|d| d.url.clone())
        .ok_or_else(|| anyhow!("Chrome for Testing has no build for {platform}"))?;
    if parse_version(&stable.version).is_none() {
        bail!("unexpected version {}", stable.version);
    }
    Ok((stable.version.clone(), url))
}

/// Downloads and unpacks the Stable build into `browser_dir`, reporting
/// `(received, total)` bytes as it goes, and returns its browser. Runs on
/// the tokio runtime.
pub async fn download(
    browser_dir: PathBuf,
    progress: impl Fn(u64, Option<u64>) + Send + Sync + 'static,
) -> Result<PathBuf> {
    let platform = platform().ok_or_else(|| {
        anyhow!("Chrome for Testing isn't available for this platform; install Chrome or Chromium")
    })?;
    let client = reqwest::Client::new();
    let json = client
        .get(VERSIONS_URL)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .context("fetching the Chrome for Testing version list")?
        .bytes()
        .await?;
    let (version, url) = stable_download(&json, platform)?;
    let root = browser_dir.join(DIR);
    std::fs::create_dir_all(&root)?;
    let archive_path = root.join(format!("{version}.zip.part"));
    let response = client
        .get(&url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .with_context(|| format!("downloading {url}"))?;
    let total = response.content_length();
    let mut file = std::fs::File::create(&archive_path)?;
    let mut received = 0u64;
    let mut stream = response.bytes_stream();
    progress(0, total);
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("downloading Chrome for Testing")?;
        file.write_all(&chunk)?;
        received += chunk.len() as u64;
        progress(received, total);
    }
    file.sync_all()?;
    drop(file);

    let staging = root.join(format!("{version}.unpacking"));
    let target = root.join(&version);
    tokio::task::spawn_blocking({
        let archive_path = archive_path.clone();
        let staging = staging.clone();
        move || -> Result<()> {
            let _ = std::fs::remove_dir_all(&staging);
            let file = std::fs::File::open(&archive_path)?;
            zip::ZipArchive::new(file)
                .and_then(|mut archive| archive.extract(&staging))
                .context("unpacking Chrome for Testing")
        }
    })
    .await??;
    let _ = std::fs::remove_file(&archive_path);
    let _ = std::fs::remove_dir_all(&target);
    std::fs::rename(&staging, &target)?;
    let browser = binary(&target, platform);
    if !browser.is_file() {
        bail!("the download didn't contain {}", browser.display());
    }
    Ok(browser)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{
        "timestamp": "2026-10-01T00:00:00.000Z",
        "channels": {
            "Beta": { "channel": "Beta", "version": "142.0.1.0", "revision": "2",
                "downloads": { "chrome": [ { "platform": "linux64", "url": "https://b/linux" } ] } },
            "Stable": { "channel": "Stable", "version": "141.0.7390.54", "revision": "1",
                "downloads": {
                    "chrome": [
                        { "platform": "linux64", "url": "https://s/linux64.zip" },
                        { "platform": "mac-arm64", "url": "https://s/mac-arm64.zip" }
                    ],
                    "chromedriver": [ { "platform": "linux64", "url": "https://s/driver.zip" } ]
                } }
        }
    }"#;

    #[::core::prelude::v1::test]
    fn picks_the_stable_chrome_for_the_platform() {
        let (version, url) = stable_download(JSON.as_bytes(), "linux64").unwrap();
        assert_eq!(version, "141.0.7390.54");
        assert_eq!(url, "https://s/linux64.zip");
        let (_, url) = stable_download(JSON.as_bytes(), "mac-arm64").unwrap();
        assert_eq!(url, "https://s/mac-arm64.zip");
        assert!(stable_download(JSON.as_bytes(), "win64").is_err());
        assert!(stable_download(b"{}", "linux64").is_err());
    }

    #[::core::prelude::v1::test]
    fn finds_the_newest_unpacked_build() {
        let Some(platform) = platform() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        for version in ["9.0.0.1", "10.0.0.1", "10.0.0.2.unpacking", "11.0.0.0"] {
            std::fs::create_dir_all(dir.path().join(DIR).join(version)).unwrap();
        }
        assert_eq!(installed(dir.path()), None);
        for version in ["9.0.0.1", "10.0.0.1"] {
            let browser = binary(&dir.path().join(DIR).join(version), platform);
            std::fs::create_dir_all(browser.parent().unwrap()).unwrap();
            std::fs::write(&browser, "").unwrap();
        }
        let found = installed(dir.path()).unwrap();
        assert!(found.starts_with(dir.path().join(DIR).join("10.0.0.1")));
    }
}
