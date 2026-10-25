//! A name edited in place, as a file manager renames: a row's label turns
//! into an outlined input. Enter commits, clicking away commits too, and Esc
//! cancels. A name that can't be used outlines it in red.

use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    input::{Input, InputEvent, InputState},
};
use gpui_kit::*;

pub(crate) enum InlineNameEvent {
    /// The name, trimmed, from Enter or (`blur`) from clicking away.
    Commit {
        name: String,
        blur: bool,
    },
    Cancel,
}

pub(crate) struct InlineName {
    input: Entity<InputState>,
    /// Whether a name could be used, checked as it's typed.
    valid: fn(&str) -> bool,
    /// Set when the owner refused the name; typing clears it.
    refused: bool,
    /// Set by Esc, so the blur that follows doesn't commit.
    cancelled: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<InlineNameEvent> for InlineName {}

impl InlineName {
    /// Edits `value` with `selection` selected, focused.
    pub fn new(
        value: &str,
        selection: Range<usize>,
        valid: fn(&str) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
        input.update(cx, |i, cx| {
            i.focus(window, cx);
            i.set_selected_range(selection, cx);
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
            InputEvent::Change => {
                this.refused = false;
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.commit(false, cx),
            InputEvent::Blur => this.commit(true, cx),
            InputEvent::Focus => {}
        });
        Self {
            input,
            valid,
            refused: false,
            cancelled: false,
            _subscriptions: vec![subscription],
        }
    }

    fn commit(&mut self, blur: bool, cx: &mut Context<Self>) {
        if !self.cancelled {
            let name = self.value(cx);
            cx.emit(InlineNameEvent::Commit { name, blur });
        }
    }

    /// The name typed, trimmed.
    pub fn value(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    /// Outlines the name in red until it's changed: the owner couldn't use it.
    pub fn refuse(&mut self, cx: &mut Context<Self>) {
        self.refused = true;
        cx.notify();
    }

    #[cfg(test)]
    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }
}

/// What renaming `name` selects: a file's name before its extension, as file
/// managers do, else all of it.
pub(crate) fn stem(name: &str, is_dir: bool) -> Range<usize> {
    let end = match name.rfind('.') {
        Some(dot) if !is_dir && dot > 0 => dot,
        _ => name.len(),
    };
    0..end
}

impl Render for InlineName {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let name = self.value(cx);
        let invalid = self.refused || (!name.is_empty() && !(self.valid)(&name));
        div()
            .size_full()
            .flex()
            .items_center()
            .rounded(theme.radius)
            .border_1()
            .border_color(if invalid {
                theme.danger
            } else {
                crate::design::brand(cx).accent
            })
            .bg(theme.background)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.cancelled = true;
                    cx.emit(InlineNameEvent::Cancel);
                }
            }))
            .child(Input::new(&self.input).small().appearance(false))
    }
}

#[cfg(test)]
mod tests {
    use super::stem;

    #[test]
    fn renaming_selects_the_name_before_the_extension() {
        assert_eq!(stem("ticket_dialog.rs", false), 0..13);
        assert_eq!(stem("archive.tar.gz", false), 0..11);
        assert_eq!(stem(".env", false), 0..4);
        assert_eq!(stem("Makefile", false), 0..8);
        assert_eq!(stem("v1.2", true), 0..4);
    }
}
