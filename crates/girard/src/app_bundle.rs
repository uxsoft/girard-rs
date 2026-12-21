//! Makes Girard run from an app bundle on macOS.
//!
//! macOS services look running apps up by bundle identifier. As a bare binary
//! (`cargo run`, `target/*/girard`, or Homebrew's `girard` symlink into the app)
//! Girard has none, and they fail: dictation can't find the window holding the
//! insertion point, hangs for a few seconds, then hides its popup. So a bare
//! binary re-executes itself from a bundle: the app it is a symlink into, or
//! a development bundle next to it.

#[cfg(target_os = "macos")]
use std::path::{Path, PathBuf};

/// Set on the re-executed process so a failed lookup can't loop.
#[cfg(target_os = "macos")]
const REEXEC_VAR: &str = "GIRARD_BUNDLE_REEXEC";

/// Must run before any other thread starts: it can replace the process, and
/// it changes the environment.
#[cfg(target_os = "macos")]
pub fn ensure() {
    use std::os::unix::process::CommandExt as _;

    if std::env::var_os(REEXEC_VAR).is_some() {
        // SAFETY: called first thing in `main`, before any other thread
        // exists that could read the environment.
        unsafe { std::env::remove_var(REEXEC_VAR) };
        return;
    }
    let Ok(invoked) = std::env::current_exe() else {
        return;
    };
    if bundle_of(&invoked).is_some() {
        return;
    }
    let target = match invoked.canonicalize() {
        Ok(real) if bundle_of(&real).is_some() => Ok(real),
        Ok(real) => dev_bundle(&real),
        Err(err) => Err(err.into()),
    };
    let target = match target {
        Ok(target) => target,
        Err(err) => {
            tracing::warn!("not running from an app bundle; dictation won't work: {err:#}");
            return;
        }
    };
    // `exec` keeps the process id, so `cargo run` and the terminal still own it.
    let err = std::process::Command::new(&target)
        .args(std::env::args_os().skip(1))
        .env(REEXEC_VAR, "1")
        .exec();
    tracing::warn!("re-executing from {}: {err}", target.display());
}

#[cfg(not(target_os = "macos"))]
pub fn ensure() {}

/// The bundle identifier of the app this process runs from, which macOS
/// shows its notifications under.
#[cfg(target_os = "macos")]
pub fn running_bundle_id() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let plist = std::fs::read_to_string(bundle_of(&exe)?.join("Contents/Info.plist")).ok()?;
    plist_string(&plist, "CFBundleIdentifier")
}

/// The string value of `key` in an XML property list.
#[cfg(target_os = "macos")]
fn plist_string(plist: &str, key: &str) -> Option<String> {
    let rest = &plist[plist.find(&format!("<key>{key}</key>"))?..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = start + rest[start..].find("</string>")?;
    Some(rest[start..end].trim().to_string())
}

/// The `.app` an executable belongs to, if it sits in one's `Contents/MacOS`.
#[cfg(target_os = "macos")]
fn bundle_of(exe: &Path) -> Option<&Path> {
    let contents = exe.parent().filter(|p| p.ends_with("MacOS"))?.parent()?;
    let app = contents.parent()?;
    (contents.ends_with("Contents")
        && app.extension().is_some_and(|ext| ext == "app")
        && contents.join("Info.plist").is_file())
    .then_some(app)
}

/// Lays out `Girard Dev.app` next to `exe` and returns the executable inside it.
#[cfg(target_os = "macos")]
fn dev_bundle(exe: &Path) -> anyhow::Result<PathBuf> {
    use anyhow::Context as _;
    use std::{fs, os::unix::fs::MetadataExt as _, time::SystemTime};

    let dir = exe.parent().context("executable has no directory")?;
    let name = exe.file_name().context("executable has no name")?;
    let app = dir.join("Girard Dev.app");
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos).with_context(|| format!("creating {}", macos.display()))?;

    let resources = app.join("Contents/Resources");
    fs::create_dir_all(&resources).with_context(|| format!("creating {}", resources.display()))?;
    let icon = icns(include_bytes!("../resources/icon-macos-1024.png"));
    let icon_path = resources.join("AppIcon.icns");
    if fs::read(&icon_path).ok().as_deref() != Some(icon.as_slice()) {
        fs::write(&icon_path, icon).with_context(|| format!("writing {}", icon_path.display()))?;
    }

    let plist = info_plist(&name.to_string_lossy(), &bundle_id(dir), Some("AppIcon"));
    let plist_path = app.join("Contents/Info.plist");
    if fs::read_to_string(&plist_path).ok().as_deref() != Some(plist.as_str()) {
        fs::write(&plist_path, plist)
            .with_context(|| format!("writing {}", plist_path.display()))?;
        // Finder and the Dock cache bundle icons until the bundle changes.
        if let Err(err) = fs::File::open(&app).and_then(|f| f.set_modified(SystemTime::now())) {
            tracing::debug!("touching {}: {err}", app.display());
        }
    }

    // Cargo writes a new file on every build, so link the current one in.
    let bundled = macos.join(name);
    let current = fs::metadata(exe)?;
    let linked =
        fs::metadata(&bundled).is_ok_and(|m| m.dev() == current.dev() && m.ino() == current.ino());
    if !linked {
        // Staged and renamed, so a concurrent launch never sees a partial file.
        let staged = macos.join(format!(
            ".{}.{}",
            name.to_string_lossy(),
            std::process::id()
        ));
        let _ = fs::remove_file(&staged);
        if fs::hard_link(exe, &staged).is_err() {
            fs::copy(exe, &staged).with_context(|| format!("copying to {}", staged.display()))?;
        }
        fs::rename(&staged, &bundled)
            .with_context(|| format!("replacing {}", bundled.display()))?;
    }
    if let Err(err) = dev_chromium(&app, exe, &name.to_string_lossy()) {
        tracing::warn!("the canvas browser won't start: {err:#}");
    }
    Ok(bundled)
}

/// Puts Chromium in the development bundle: the framework the build
/// downloaded, and helper apps running this build's executable.
#[cfg(target_os = "macos")]
fn dev_chromium(app: &Path, exe: &Path, name: &str) -> anyhow::Result<()> {
    use anyhow::Context as _;
    use std::fs;

    let dir = exe.parent().context("executable has no directory")?;
    // With CEF_PATH set, cef-dll-sys builds against that distribution and
    // downloads nothing. The one the binary was built with comes first.
    let candidates: Vec<PathBuf> = option_env!("CEF_PATH")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::var_os("CEF_PATH").map(PathBuf::from))
        .collect();
    let cef = cef_distribution(dir, &candidates)?;
    let frameworks = app.join("Contents/Frameworks");
    fs::create_dir_all(&frameworks)?;
    let framework = frameworks.join(CEF_FRAMEWORK);
    let source = cef.join(CEF_FRAMEWORK);
    if fs::read_link(&framework).ok().as_deref() != Some(source.as_path()) {
        let _ = fs::remove_file(&framework);
        std::os::unix::fs::symlink(&source, &framework)?;
    }
    for kind in ["", " (GPU)", " (Renderer)", " (Plugin)"] {
        let helper_name = format!("{name} Helper{kind}");
        let helper = frameworks.join(format!("{helper_name}.app"));
        let macos = helper.join("Contents/MacOS");
        fs::create_dir_all(&macos)?;
        let plist = info_plist(&helper_name, &format!("{}.helper", crate::APP_ID), None);
        fs::write(helper.join("Contents/Info.plist"), plist)?;
        let bundled = macos.join(&helper_name);
        let _ = fs::remove_file(&bundled);
        if fs::hard_link(exe, &bundled).is_err() {
            fs::copy(exe, &bundled)?;
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
const CEF_FRAMEWORK: &str = "Chromium Embedded Framework.framework";

/// The CEF distribution for the build in `dir`: the first of `candidates`
/// holding the framework, else the newest one cef-dll-sys downloaded there.
#[cfg(target_os = "macos")]
fn cef_distribution(dir: &Path, candidates: &[PathBuf]) -> anyhow::Result<PathBuf> {
    use anyhow::Context as _;
    use std::fs;

    if let Some(cef) = candidates.iter().find(|p| p.join(CEF_FRAMEWORK).is_dir()) {
        return Ok(cef.clone());
    }
    // OUT_DIR is build/cef-dll-sys/<hash>/out in the build-dir layout Cargo
    // 1.100 made the default, build/cef-dll-sys-<hash>/out before it.
    let new_layout = fs::read_dir(dir.join("build/cef-dll-sys"))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path());
    let old_layout = fs::read_dir(dir.join("build"))?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("cef-dll-sys-"))
        .map(|e| e.path());
    new_layout
        .chain(old_layout)
        .filter_map(|build| fs::read_dir(build.join("out")).ok())
        .flatten()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.join(CEF_FRAMEWORK).is_dir())
        .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .context("no CEF distribution in CEF_PATH or the build directory")
}

/// Unique per build directory, so a debug and a release build running side
/// by side, or the installed app, aren't mistaken for one another.
#[cfg(target_os = "macos")]
fn bundle_id(dir: &Path) -> String {
    let profile: String = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("{}.dev.{profile}", crate::APP_ID)
}

#[cfg(target_os = "macos")]
fn info_plist(executable: &str, bundle_id: &str, icon: Option<&str>) -> String {
    let icon = icon
        .map(|icon| format!("\n  <key>CFBundleIconFile</key><string>{icon}</string>"))
        .unwrap_or_default();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Girard</string>
  <key>CFBundleIdentifier</key><string>{bundle_id}</string>
  <key>CFBundleExecutable</key><string>{executable}</string>{icon}
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
"#
    )
}

/// An `.icns` holding `png`, a 1024×1024 PNG, as its `ic10` (512@2x) image;
/// macOS scales it for the smaller sizes. `scripts/bundle-macos.sh` builds
/// the full set for releases.
#[cfg(target_os = "macos")]
fn icns(png: &[u8]) -> Vec<u8> {
    const HEADER: u32 = 8;
    let entry = HEADER + png.len() as u32;
    let mut out = Vec::with_capacity((HEADER + entry) as usize);
    out.extend_from_slice(b"icns");
    out.extend_from_slice(&(HEADER + entry).to_be_bytes());
    out.extend_from_slice(b"ic10");
    out.extend_from_slice(&entry.to_be_bytes());
    out.extend_from_slice(png);
    out
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    fn fake_app(root: &Path) -> PathBuf {
        let macos = root.join("Girard.app/Contents/MacOS");
        fs::create_dir_all(&macos).unwrap();
        fs::write(root.join("Girard.app/Contents/Info.plist"), "").unwrap();
        let exe = macos.join("girard");
        fs::write(&exe, "").unwrap();
        exe
    }

    #[test]
    fn bundle_of_recognizes_app_executables_only() {
        let dir = tempfile::tempdir().unwrap();
        let exe = fake_app(dir.path());
        assert_eq!(
            bundle_of(&exe),
            Some(dir.path().join("Girard.app").as_path())
        );
        let bare = dir.path().join("girard");
        fs::write(&bare, "").unwrap();
        assert_eq!(bundle_of(&bare), None);
        fs::remove_file(dir.path().join("Girard.app/Contents/Info.plist")).unwrap();
        assert_eq!(bundle_of(&exe), None, "a bundle needs its Info.plist");
    }

    #[test]
    fn bundle_id_is_per_build_directory() {
        assert_eq!(
            bundle_id(Path::new("/repo/target/debug")),
            "dev.uxsoft.Girard.dev.debug"
        );
        assert_eq!(
            bundle_id(Path::new("/repo/target/my_profile")),
            "dev.uxsoft.Girard.dev.my-profile"
        );
    }

    #[test]
    fn plist_string_reads_the_bundle_id() {
        let plist = info_plist("girard", "dev.uxsoft.Girard.dev.debug", None);
        assert_eq!(
            plist_string(&plist, "CFBundleIdentifier").as_deref(),
            Some("dev.uxsoft.Girard.dev.debug")
        );
        assert_eq!(plist_string(&plist, "Missing"), None);
    }

    #[test]
    fn cef_distribution_prefers_cef_path_over_the_build_directory() {
        let dir = tempfile::tempdir().unwrap();
        let downloaded = dir.path().join("build/cef-dll-sys-1/out/cef_macos");
        fs::create_dir_all(downloaded.join(CEF_FRAMEWORK)).unwrap();
        let external = dir.path().join("cef");
        fs::create_dir_all(external.join(CEF_FRAMEWORK)).unwrap();
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();

        assert_eq!(
            cef_distribution(dir.path(), &[empty.clone(), external.clone()]).unwrap(),
            external
        );
        assert_eq!(cef_distribution(dir.path(), &[empty]).unwrap(), downloaded);
        assert!(cef_distribution(&dir.path().join("nothing"), &[]).is_err());
    }

    #[test]
    fn cef_distribution_finds_the_cargo_1_100_build_layout() {
        let dir = tempfile::tempdir().unwrap();
        let downloaded = dir.path().join("build/cef-dll-sys/0123abcd/out/cef_macos");
        fs::create_dir_all(downloaded.join(CEF_FRAMEWORK)).unwrap();
        // The library unit's directory has an out/ too, without CEF.
        fs::create_dir_all(dir.path().join("build/cef-dll-sys/4567ef01/out")).unwrap();

        assert_eq!(cef_distribution(dir.path(), &[]).unwrap(), downloaded);
    }

    #[test]
    fn dev_bundle_links_the_current_build() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("girard");
        fs::write(&exe, "build 1").unwrap();
        let bundled = dev_bundle(&exe).unwrap();
        assert_eq!(
            bundled,
            dir.path().join("Girard Dev.app/Contents/MacOS/girard")
        );
        assert_eq!(
            bundle_of(&bundled),
            Some(dir.path().join("Girard Dev.app").as_path())
        );
        let plist =
            fs::read_to_string(dir.path().join("Girard Dev.app/Contents/Info.plist")).unwrap();
        assert!(plist.contains("<string>girard</string>"), "{plist}");
        assert!(plist.contains("<string>AppIcon</string>"), "{plist}");
        let icon = fs::read(
            dir.path()
                .join("Girard Dev.app/Contents/Resources/AppIcon.icns"),
        )
        .unwrap();
        assert_eq!(&icon[..4], b"icns");
        assert_eq!(
            u32::from_be_bytes(icon[4..8].try_into().unwrap()) as usize,
            icon.len()
        );

        // Cargo replaces the file rather than rewriting it.
        fs::remove_file(&exe).unwrap();
        fs::write(&exe, "build 2").unwrap();
        assert_eq!(dev_bundle(&exe).unwrap(), bundled);
        assert_eq!(fs::read_to_string(&bundled).unwrap(), "build 2");
        let leftovers: Vec<_> = fs::read_dir(bundled.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["girard"]);
    }
}
