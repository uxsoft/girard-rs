//! A sandbox's Dockerfile, edited in a window of its own so it can be as
//! big as the screen. The form keeps the text; the window's editor reports
//! each edit back to it.

use super::*;
use crate::design::px;

/// The window's size when it opens.
fn opening_size() -> Size<Pixels> {
    size(px(960.), px(760.))
}

pub(super) struct DockerfileWindow {
    editor: Entity<CodeEditor>,
}

/// Opens a window titled `title` editing `text`, on the display `opener` is
/// on; the task gives it with its editor once it is open.
pub(super) fn open(
    text: String,
    title: String,
    opener: &Window,
    cx: &mut App,
) -> Task<anyhow::Result<(AnyWindowHandle, Entity<CodeEditor>)>> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            opener.display(cx).map(|display| display.id()),
            opening_size(),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(480.), px(320.))),
        app_id: Some(crate::APP_ID.into()),
        icon: crate::window_icon(),
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, |window, cx| {
        crate::design::follow_system_appearance(window);
        let editor = cx.new(|cx| {
            CodeEditor::new(
                text,
                code_editor::Options::language(code_editor::DOCKERFILE),
                window,
                cx,
            )
        });
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        cx.new(|_| DockerfileWindow { editor })
    });
    cx.spawn(async move |cx| {
        let (window, view) = opening.await?;
        let editor = cx.update(|cx| view.read(cx).editor.clone());
        Ok((window, editor))
    })
}

impl Render for DockerfileWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let editor = self.editor.clone();
        v_flex()
            .size_full()
            .gap_2()
            .p_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                "The image must install the CLIs of the agents that use it \
                                 (claude, codex or copilot). Each session runs a container of \
                                 its own from it.",
                            ),
                    )
                    .child(
                        crate::design::compact_button("sandbox-dockerfile-reset")
                            .label("Reset to template")
                            .xsmall()
                            .ghost()
                            .tooltip(
                                "Replace it with Girard's Dockerfile, which installs every \
                                 harness's CLI",
                            )
                            .on_click(move |_, window, cx| {
                                let template = containers::templates::default_dockerfile();
                                editor.update(cx, |editor, cx| {
                                    editor.replace_text(template, window, cx)
                                });
                            }),
                    )
                    .child(
                        crate::design::button("sandbox-dockerfile-done")
                            .label("Done")
                            .small()
                            .primary()
                            .tooltip("Back to the sandbox, which still needs saving")
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .child(self.editor.clone())
    }
}
