//! A sandbox's image build: its status, Build, Rebuild and Cancel, and the
//! build's log.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::spinner::Spinner;

use super::*;
use crate::containers::images::ImageStatus;

/// Build log lines shown when the log is open.
const LOG_LINES: usize = 14;

/// "1.2 GB", "340 MB".
fn format_size(bytes: u64) -> String {
    const MB: f64 = 1024. * 1024.;
    let mb = bytes as f64 / MB;
    if mb >= 1024. {
        format!("{:.1} GB", mb / 1024.)
    } else {
        format!("{mb:.0} MB")
    }
}

/// When an image was built: the time today, else the date.
fn format_built(created: i64) -> String {
    let Some(at) = chrono::DateTime::from_timestamp(created, 0) else {
        return String::new();
    };
    let at = at.with_timezone(&chrono::Local);
    if at.date_naive() == chrono::Local::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%-d %b").to_string()
    }
}

/// What an image's status says, with a shape to tell it by.
pub(crate) fn status_text(status: &ImageStatus) -> (Option<Lucide>, String) {
    match status {
        ImageStatus::Unknown => (None, "Checking…".into()),
        ImageStatus::NotBuilt => (Some(Lucide::Circle), "Not built".into()),
        ImageStatus::Queued => (Some(Lucide::Clock), "Waiting for another build".into()),
        ImageStatus::Building { started } => (
            None,
            format!(
                "Building · {}",
                crate::text::format_elapsed(started.elapsed())
            ),
        ),
        ImageStatus::Ready(info) => {
            let mut text = format!("Ready · built {}", format_built(info.created));
            if info.size > 0 {
                text.push_str(&format!(" · {}", format_size(info.size)));
            }
            (Some(Lucide::CircleCheck), text)
        }
        ImageStatus::Failed(_) => (Some(Lucide::CircleX), "Build failed".into()),
        ImageStatus::Cancelled => (Some(Lucide::CircleSlash), "Build cancelled".into()),
    }
}

/// The last `lines` lines of `text`.
fn tail(text: &str, lines: usize) -> &str {
    let text = text.trim_end();
    let total = text.lines().count();
    if total <= lines {
        return text;
    }
    let skip = total - lines;
    let start = text
        .match_indices('\n')
        .nth(skip - 1)
        .map_or(0, |(ix, _)| ix + 1);
    &text[start..]
}

impl SandboxSettings {
    /// Builds the Dockerfile in the editor; `no_cache` rebuilds every layer.
    fn build_image(&mut self, no_cache: bool, cx: &mut Context<Self>) {
        let Some(form) = &self.form else {
            return;
        };
        let dockerfile = form.dockerfile.read(cx).text(cx);
        if dockerfile.trim().is_empty() {
            self.update_form(cx, |form| {
                form.error = Some("Write a Dockerfile first.".into())
            });
            return;
        }
        let runtime = form.runtime;
        let Some(id) = form.editing.clone() else {
            return;
        };
        images::hub(cx).update(cx, |hub, cx| {
            hub.build(&id, &dockerfile, runtime, no_cache, cx)
        });
        if let Some(form) = &mut self.form {
            form.show_log = true;
        }
        cx.notify();
    }

    fn cancel_build(&mut self, id: &str, cx: &mut Context<Self>) {
        images::hub(cx).update(cx, |hub, cx| hub.cancel(id, cx));
    }

    /// A sandbox card's image line: its runtime, its image's status, and
    /// Build or Cancel.
    pub(super) fn render_card_status(
        &self,
        sandbox: &Sandbox,
        runtime: ContainerRuntime,
        busy: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = sandbox.id.clone();
        let (status, dockerfile) = match &sandbox.dockerfile {
            Some(dockerfile) => (
                images::hub(cx).read(cx).status(&id, dockerfile),
                Some(dockerfile.clone()),
            ),
            None => (ImageStatus::Failed("No Dockerfile".into()), None),
        };
        let (icon, text) = status_text(&status);
        let color = match &status {
            ImageStatus::Ready(_) => theme.success,
            ImageStatus::Failed(_) => theme.danger,
            _ => theme.muted_foreground,
        };
        let cancel = id.clone();
        let action = if status.is_busy() {
            Some(
                crate::design::compact_button(SharedString::from(format!(
                    "sandbox-card-cancel-{id}"
                )))
                .label("Cancel")
                .xsmall()
                .ghost()
                .tooltip("Stop the image build")
                .on_click(cx.listener(move |this, _, _, cx| this.cancel_build(&cancel, cx))),
            )
        } else if matches!(
            status,
            ImageStatus::NotBuilt | ImageStatus::Failed(_) | ImageStatus::Cancelled
        ) && let Some(dockerfile) = dockerfile
        {
            Some(
                crate::design::compact_button(SharedString::from(format!(
                    "sandbox-card-build-{id}"
                )))
                .label("Build")
                .xsmall()
                .ghost()
                .disabled(busy || self.podman.is_none())
                .tooltip("Build the container image now")
                .on_click(cx.listener(move |_, _, _, cx| {
                    images::hub(cx).update(cx, |hub, cx| {
                        hub.build(&id, &dockerfile, runtime, false, cx)
                    })
                })),
            )
        } else {
            None
        };
        Some(
            h_flex()
                .gap_1p5()
                .text_xs()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("{} ·", runtime.label())),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .text_color(color)
                        .child(match icon {
                            Some(icon) => gpui_kit::component::Icon::new(icon)
                                .xsmall()
                                .into_any_element(),
                            None => Spinner::new().xsmall().into_any_element(),
                        })
                        .child(text),
                )
                .children(action)
                .into_any_element(),
        )
    }

    /// The image's status, Build, Rebuild and Cancel, and the build's log.
    pub(super) fn render_build(
        &self,
        id: &str,
        form: &SandboxForm,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = id.to_string();
        let dockerfile = form.dockerfile.read(cx).text(cx);
        let hub = images::hub(cx);
        let hub = hub.read(cx);
        let status = hub.status(&id, &dockerfile);
        // An edited Dockerfile whose saved one is built.
        let saved_ready = form.dockerfile.read(cx).is_dirty(cx)
            && matches!(
                hub.status(&id, form.dockerfile.read(cx).original()),
                ImageStatus::Ready(_)
            );
        let log = hub
            .build_of(&id, &dockerfile)
            .map(|b| b.log.text.clone())
            .unwrap_or_default();
        let podman = self.podman.is_some();
        let busy = status.is_busy();
        let (icon, mut text) = status_text(&status);
        if saved_ready && !matches!(status, ImageStatus::Ready(_)) && !busy {
            text = "Changed since the last build".into();
        }
        let color = match &status {
            ImageStatus::Ready(_) => theme.success,
            ImageStatus::Failed(_) => theme.danger,
            _ => theme.muted_foreground,
        };
        let ready = matches!(status, ImageStatus::Ready(_));
        let cancel_id = id.clone();
        let row = h_flex()
            .gap_2()
            .flex_wrap()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(160.))
                    .gap_1p5()
                    .text_xs()
                    .text_color(color)
                    .child(match icon {
                        Some(icon) => gpui_kit::component::Icon::new(icon)
                            .xsmall()
                            .into_any_element(),
                        None => Spinner::new().xsmall().into_any_element(),
                    })
                    .child(text),
            )
            .when(busy, |row| {
                row.child(
                    crate::design::compact_button("sandbox-build-cancel")
                        .label("Cancel")
                        .xsmall()
                        .ghost()
                        .tooltip("Stop the build")
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.cancel_build(&cancel_id, cx)),
                        ),
                )
            })
            .when(!busy && !ready, |row| {
                row.child(
                    crate::design::compact_button("sandbox-build")
                        .label("Build")
                        .xsmall()
                        .primary()
                        .disabled(!podman)
                        .tooltip("Build the image now, so sessions start right away")
                        .on_click(cx.listener(|this, _, _, cx| this.build_image(false, cx))),
                )
            })
            .when(!busy && ready, |row| {
                row.child(
                    crate::design::compact_button("sandbox-rebuild")
                        .label("Rebuild")
                        .xsmall()
                        .secondary()
                        .disabled(!podman)
                        .tooltip("Build every layer again, e.g. for newer CLIs")
                        .on_click(cx.listener(|this, _, _, cx| this.build_image(true, cx))),
                )
            })
            .when(!log.is_empty(), |row| {
                row.child(
                    crate::design::compact_button("sandbox-build-log")
                        .label(if form.show_log {
                            "Hide log"
                        } else {
                            "Show log"
                        })
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.update_form(cx, |form| form.show_log = !form.show_log)
                        })),
                )
            });
        let failure = match &status {
            ImageStatus::Failed(error) => Some(error.clone()),
            _ => None,
        };
        v_flex()
            .gap_1()
            .child(row)
            .when_some(failure, |d, error| {
                d.child(div().text_xs().text_color(theme.danger).child(error))
            })
            .when(form.show_log && !log.is_empty(), |d| {
                d.child(crate::chat::mono_block(
                    "sandbox-build-output",
                    tail(&log, LOG_LINES).to_string(),
                    cx,
                ))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn sizes_and_statuses_read_well() {
        assert_eq!(format_size(340 * 1024 * 1024), "340 MB");
        assert_eq!(format_size(1288 * 1024 * 1024), "1.3 GB");
        assert_eq!(status_text(&ImageStatus::NotBuilt).1, "Not built");
        assert!(status_text(&ImageStatus::Unknown).0.is_none(), "a spinner");
        assert_eq!(tail("a\nb\nc\n", 2), "b\nc");
    }
}
