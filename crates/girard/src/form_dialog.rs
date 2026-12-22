//! What the ticket, automation and worktree setup dialogs share: a movable
//! dialog that saves on Enter, Cmd+Enter (Ctrl+Enter elsewhere) anywhere in
//! the form, and Cancel and Save buttons that ask before discarding edits.

use gpui_kit::component::{Disableable as _, WindowExt as _, button::ButtonVariants as _};
use gpui_kit::*;

use crate::movable_dialog::{FitChildExt as _, MovableDialogExt as _};

/// What the save shortcut is called on this platform.
pub fn save_key() -> &'static str {
    if cfg!(target_os = "macos") {
        "⌘Enter"
    } else {
        "Ctrl+Enter"
    }
}

/// Whether `event` is the save shortcut.
pub fn is_save_key(event: &KeyDownEvent, cx: &App) -> bool {
    event.keystroke.key == "enter" && event.keystroke.modifiers.secondary(cx)
}

pub trait FormDialog: Render + Sized {
    /// Ends the ids of the Cancel and Save buttons: `cancel-{ID}`, `save-{ID}`.
    const ID: &'static str;
    /// What the discard prompt calls the edits.
    const EDITS: &'static str;

    /// Validates the form and emits its saved event; whoever opened the
    /// dialog closes it.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>);

    fn has_unsaved_changes(&self, cx: &App) -> bool;

    /// Whether the dialog may close now. With unsaved changes it stays open
    /// and asks whether to discard them.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.has_unsaved_changes(cx) {
            return true;
        }
        crate::confirm::discard_changes(Self::EDITS, window, cx);
        false
    }

    /// Opens `view` in a dialog that saves on Enter and asks before
    /// discarding unsaved changes.
    fn open_form(view: Entity<Self>, title: &'static str, window: &mut Window, cx: &mut App) {
        window.open_movable_dialog(cx, title, move |dialog, _, _| {
            let submit = view.clone();
            let cancel = view.clone();
            dialog
                .w(crate::design::layout_px(640.))
                .fit_child(view.clone())
                // Enter confirms the dialog; save instead of just closing it.
                // The saved event's subscriber closes it once it is stored.
                .on_ok(move |_, window, cx| {
                    submit.update(cx, |dialog, cx| dialog.submit(window, cx));
                    false
                })
                // Esc, the backdrop and the close button.
                .on_cancel(move |_, window, cx| {
                    cancel.update(cx, |dialog, cx| dialog.confirm_close(window, cx))
                })
        });
    }

    /// Saves on the save shortcut from anywhere in the form; for
    /// `capture_key_down`.
    fn save_on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if is_save_key(event, cx) {
            cx.stop_propagation();
            self.submit(window, cx);
        }
    }

    /// The Cancel and Save buttons ending the form.
    fn buttons(
        &self,
        save: &'static str,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> [AnyElement; 2] {
        [
            crate::design::button(SharedString::from(format!("cancel-{}", Self::ID)))
                .ghost()
                .label("Cancel")
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.confirm_close(window, cx) {
                        window.close_dialog(cx)
                    }
                }))
                .into_any_element(),
            crate::design::button(SharedString::from(format!("save-{}", Self::ID)))
                .primary()
                .label(save)
                .disabled(disabled)
                .tooltip(save_key())
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx)))
                .into_any_element(),
        ]
    }
}
