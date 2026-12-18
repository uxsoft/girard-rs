//! Putting the computer to sleep or shutting it down, which the workspace
//! does once every agent is done when the user asked it to (see
//! `workspace/power.rs`).

use gpui_kit::*;

/// What to do with the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PowerAction {
    Sleep,
    ShutDown,
}

impl PowerAction {
    pub const ALL: [Self; 2] = [Self::Sleep, Self::ShutDown];

    /// "Sleep", "Shut down".
    pub fn label(self) -> &'static str {
        match self {
            Self::Sleep => "Sleep",
            Self::ShutDown => "Shut down",
        }
    }

    /// "sleep", "shut down", for the middle of a sentence.
    pub fn verb(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::ShutDown => "shut down",
        }
    }

    /// "Sleeping", "Shutting down".
    pub fn verb_ing(self) -> &'static str {
        match self {
            Self::Sleep => "Sleeping",
            Self::ShutDown => "Shutting down",
        }
    }

    /// The palette key's last part.
    pub fn key(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::ShutDown => "shutdown",
        }
    }
}

/// The program and arguments that do `action` on this OS, if Girard knows
/// one.
pub fn command(action: PowerAction) -> Option<(&'static str, &'static [&'static str])> {
    // One type for every arm, whose argument lists differ in length.
    type Command = (&'static str, &'static [&'static str]);
    #[cfg(target_os = "linux")]
    {
        // logind lets the active session's user do both without root.
        Some::<Command>(match action {
            PowerAction::Sleep => ("systemctl", &["suspend"]),
            PowerAction::ShutDown => ("systemctl", &["poweroff"]),
        })
    }
    #[cfg(target_os = "macos")]
    {
        Some::<Command>(match action {
            PowerAction::Sleep => ("pmset", &["sleepnow"]),
            PowerAction::ShutDown => (
                "osascript",
                &["-e", "tell application \"System Events\" to shut down"],
            ),
        })
    }
    #[cfg(target_os = "windows")]
    {
        Some::<Command>(match action {
            // `rundll32 powrprof.dll,SetSuspendState` hibernates wherever
            // hibernation is on; this asks for suspend itself.
            PowerAction::Sleep => (
                "powershell.exe",
                &[
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "Add-Type -AssemblyName System.Windows.Forms; \
                     [void][System.Windows.Forms.Application]::SetSuspendState(\
                     [System.Windows.Forms.PowerState]::Suspend, $false, $false)",
                ],
            ),
            PowerAction::ShutDown => ("shutdown", &["/s", "/t", "0"]),
        })
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = action;
        None
    }
}

/// Whether this OS can do power actions at all.
pub fn supported() -> bool {
    command(PowerAction::Sleep).is_some()
}

/// Runs power actions in place of the OS, so tests never put the machine
/// to sleep.
pub struct PowerRunner(pub Box<dyn Fn(PowerAction) -> anyhow::Result<()>>);
impl Global for PowerRunner {}

/// Does `action`: through the [`PowerRunner`] when one is set, only logs it
/// with `GIRARD_POWER_DRY_RUN=1`, and otherwise runs the OS's command.
pub fn run(action: PowerAction, cx: &App) -> Task<anyhow::Result<()>> {
    if let Some(runner) = cx.try_global::<PowerRunner>() {
        return Task::ready((runner.0)(action));
    }
    if std::env::var_os("GIRARD_POWER_DRY_RUN").is_some_and(|v| v != "0" && !v.is_empty()) {
        tracing::info!(?action, "power action (dry run)");
        return Task::ready(Ok(()));
    }
    let Some((program, args)) = command(action) else {
        return Task::ready(Err(anyhow::anyhow!("not supported on this system")));
    };
    cx.background_executor().spawn(async move {
        let output = std::process::Command::new(program).args(args).output()?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let reason = stderr.lines().map(str::trim).find(|l| !l.is_empty());
            Err(anyhow::anyhow!(
                "{program} failed: {}",
                reason.map_or_else(|| output.status.to_string(), str::to_string)
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{PowerAction, command, supported};

    #[test]
    fn commands_match_the_os() {
        #[cfg(target_os = "linux")]
        {
            assert_eq!(
                command(PowerAction::Sleep),
                Some(("systemctl", &["suspend"][..]))
            );
            assert_eq!(
                command(PowerAction::ShutDown),
                Some(("systemctl", &["poweroff"][..]))
            );
        }
        #[cfg(target_os = "macos")]
        {
            assert_eq!(
                command(PowerAction::Sleep),
                Some(("pmset", &["sleepnow"][..]))
            );
            assert_eq!(command(PowerAction::ShutDown).unwrap().0, "osascript");
        }
        for action in PowerAction::ALL {
            assert_eq!(command(action).is_some(), supported());
        }
    }
}
