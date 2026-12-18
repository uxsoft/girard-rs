//! The number on the app's icon: how many sessions need you. macOS shows it
//! on the Dock icon. On Linux, KDE Plasma's task manager, Ubuntu Dock and
//! Dash to Dock do; other docks ignore the signal. The system draws it, and
//! takes it away when Girard quits.
//!
//! Each system's `platform` module says whether it is `SUPPORTED` and how to
//! `show` a count.

use gpui_kit::{App, Global};

/// Whether this system has badges for Girard to set.
pub use platform::SUPPORTED;

/// What the icon shows now.
#[derive(Default)]
struct Shown(usize);
impl Global for Shown {}

/// Puts `count` on the app's icon; 0 takes the badge away.
pub fn set(count: usize, cx: &mut App) {
    if shown(cx) == count {
        return;
    }
    cx.set_global(Shown(count));
    // Tests mustn't badge the Girard you work in.
    if !cfg!(test) {
        platform::show(count);
    }
}

/// The number on the app's icon.
pub fn shown(cx: &App) -> usize {
    cx.try_global::<Shown>().map_or(0, |shown| shown.0)
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    pub const SUPPORTED: bool = true;

    pub fn show(count: usize) {
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
        NSApplication::sharedApplication(main_thread)
            .dockTile()
            .setBadgeLabel(label.as_deref());
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        collections::HashMap,
        sync::{
            OnceLock,
            mpsc::{Receiver, RecvTimeoutError, Sender, channel},
        },
        time::Duration,
    };

    use zbus::{Connection, Variant};

    pub const SUPPORTED: bool = true;

    const PATH: &str = "/dev/uxsoft/Girard";
    const INTERFACE: &str = "com.canonical.Unity.LauncherEntry";
    /// How long after a failure to try again, doubling up to the last.
    const RETRY: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

    /// Hands `count` to the thread that talks to the docks, so the window
    /// never waits for the bus.
    pub fn show(count: usize) {
        static COUNTS: OnceLock<Sender<usize>> = OnceLock::new();
        let counts = COUNTS.get_or_init(|| {
            let (sender, counts) = channel();
            let spawned = std::thread::Builder::new()
                .name("app-badge".into())
                .spawn(move || {
                    // It stays open: docks take the badge away when its
                    // sender leaves the bus.
                    let mut bus = None;
                    deliver(&counts, RETRY, |count| {
                        let sent = send(&mut bus, count);
                        if sent.is_err() {
                            bus = None;
                        }
                        sent
                    });
                });
            if let Err(err) = spawned {
                tracing::warn!("app icon badge: {err}");
            }
            sender
        });
        counts.send(count).ok();
    }

    /// Sends every count that arrives, until there can be no more. One that
    /// fails is tried again until it, or a newer one, gets through.
    pub(super) fn deliver<E: std::fmt::Display>(
        counts: &Receiver<usize>,
        (first_retry, last_retry): (Duration, Duration),
        mut send: impl FnMut(usize) -> Result<(), E>,
    ) {
        let mut unsent = None;
        let mut retry = first_retry;
        loop {
            let arrived = match unsent {
                Some(_) => counts.recv_timeout(retry),
                None => counts.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let count = match (arrived, unsent) {
                // Only the latest matters.
                (Ok(count), _) => counts.try_iter().last().unwrap_or(count),
                (Err(RecvTimeoutError::Timeout), Some(count)) => {
                    retry = (retry * 2).min(last_retry);
                    count
                }
                (Err(_), _) => return,
            };
            match send(count) {
                Ok(()) => {
                    unsent = None;
                    retry = first_retry;
                }
                Err(err) => {
                    // Once per outage.
                    if unsent.is_none() {
                        tracing::warn!("app icon badge: {err}; trying again");
                    }
                    unsent = Some(count);
                }
            }
        }
    }

    /// Tells the docks `count` over `bus`, connected if need be.
    fn send(bus: &mut Option<Connection>, count: usize) -> zbus::Result<()> {
        let bus = match bus {
            Some(bus) => bus,
            None => bus.insert(zbus::block_on(Connection::session())?),
        };
        zbus::block_on(bus.emit_signal(None::<&str>, PATH, INTERFACE, "Update", &update(count)))
    }

    /// The signal's body: the app, by its desktop entry, and what to show.
    pub(super) fn update(count: usize) -> (String, HashMap<&'static str, Variant<'static>>) {
        let count = i64::try_from(count).unwrap_or(i64::MAX);
        (
            format!("application://{}.desktop", crate::APP_ID),
            HashMap::from([
                ("count", Variant::from(count)),
                ("count-visible", Variant::from(count > 0)),
            ]),
        )
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    pub const SUPPORTED: bool = false;

    pub fn show(_count: usize) {}
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::{sync::mpsc::channel, time::Duration};

    use super::platform::{deliver, update};
    use zbus::{DynamicType as _, Variant};

    #[test]
    fn docks_get_the_desktop_entry_and_the_count() {
        let body = update(3);
        assert_eq!(body.signature().to_string(), "(sa{sv})");
        assert_eq!(body.0, "application://dev.uxsoft.Girard.desktop");
        assert_eq!(body.1["count"], Variant::from(3i64));
        assert_eq!(body.1["count-visible"], Variant::from(true));
        assert_eq!(update(0).1["count-visible"], Variant::from(false));
    }

    #[test]
    fn a_count_that_fails_is_sent_again_and_later_ones_still_go() {
        let (sender, counts) = channel();
        let (tried, tries) = channel();
        let thread = std::thread::spawn(move || {
            let mut failures = 2;
            deliver(
                &counts,
                (Duration::from_millis(1), Duration::from_millis(2)),
                |count| {
                    let failed = count == 0 && failures > 0;
                    failures -= usize::from(failed);
                    tried.send((count, !failed)).unwrap();
                    if failed { Err("no bus") } else { Ok(()) }
                },
            );
        });
        let next = || tries.recv_timeout(Duration::from_secs(10)).unwrap();
        sender.send(3).unwrap();
        assert_eq!(next(), (3, true));
        // The last session is answered while the bus is away.
        sender.send(0).unwrap();
        assert_eq!(
            [next(), next(), next()],
            [(0, false), (0, false), (0, true)]
        );
        sender.send(2).unwrap();
        assert_eq!(next(), (2, true));
        drop(sender);
        thread.join().unwrap();
        assert!(tries.try_recv().is_err(), "each count goes once");
    }
}
