//! Opens URLs and files in the user's default app without blocking the UI:
//! launchers like `xdg-open` can wait for the app they start.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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

/// A code editor found on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Editor {
    pub name: &'static str,
    command: EditorCommand,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EditorCommand {
    /// Its command-line tool, which takes the folder to open.
    Tool(PathBuf),
    /// A macOS app installed without its command-line tool.
    #[cfg(target_os = "macos")]
    App(&'static str),
}

/// The editors looked for: what menus call them, what their command-line
/// tool may be called, and their macOS app.
const EDITORS: [(&str, &[&str], &str); 3] = [
    (
        "VS Code",
        if cfg!(windows) {
            &["code.cmd"]
        } else {
            &["code"]
        },
        "Visual Studio Code",
    ),
    (
        "Cursor",
        if cfg!(windows) {
            &["cursor.cmd"]
        } else {
            &["cursor"]
        },
        "Cursor",
    ),
    (
        "Zed",
        // Arch Linux calls it zeditor.
        if cfg!(windows) {
            &["zed.exe"]
        } else {
            &["zed", "zeditor"]
        },
        "Zed",
    ),
];

static FOUND_EDITORS: OnceLock<Vec<Editor>> = OnceLock::new();

/// Looks for the installed editors in the background, once, so menus can
/// list them.
pub fn find_editors() {
    crate::runtime::rt().spawn_blocking(|| FOUND_EDITORS.get_or_init(installed_editors));
}

/// The installed editors, empty until [`find_editors`] is done.
pub fn editors() -> &'static [Editor] {
    FOUND_EDITORS.get().map(Vec::as_slice).unwrap_or_default()
}

fn installed_editors() -> Vec<Editor> {
    EDITORS
        .into_iter()
        .filter_map(|(name, tools, _app)| {
            let tool = tools
                .iter()
                .find_map(|tool| agent_core::find_tool(tool, ""))
                .map(EditorCommand::Tool);
            #[cfg(target_os = "macos")]
            let tool = tool.or_else(|| {
                let home = dirs::home_dir().unwrap_or_default();
                [Path::new("/Applications"), &home.join("Applications")]
                    .iter()
                    .any(|apps| apps.join(format!("{_app}.app")).is_dir())
                    .then_some(EditorCommand::App(_app))
            });
            Some(Editor {
                name,
                command: tool?,
            })
        })
        .collect()
}

/// Opens `folder` in `editor`.
pub fn open_in_editor(editor: &Editor, folder: &Path) {
    let (editor, folder) = (editor.clone(), folder.to_owned());
    crate::runtime::rt().spawn_blocking(move || {
        let mut command = match &editor.command {
            EditorCommand::Tool(tool) => std::process::Command::new(tool),
            #[cfg(target_os = "macos")]
            EditorCommand::App(app) => {
                let mut open = std::process::Command::new("open");
                open.args(["-a", app]);
                open
            }
        };
        // Waits for the launcher, which returns at once, to reap it.
        let status = command
            .arg(&folder)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if let Err(err) = status {
            tracing::warn!("open {} in {}: {err}", folder.display(), editor.name);
        }
    });
}
