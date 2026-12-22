//! Quitting asks first when it would stop agents or lose edits.

use super::*;
use crate::confirm::Confirm;

/// How many conversations, files or tickets are named one by one.
const NAMED: usize = 4;

/// What quitting now would stop or lose.
#[derive(Debug, Default, PartialEq)]
pub(super) struct AtStake {
    /// Titles of conversations whose agents are at work.
    agents: Vec<String>,
    /// Names of files with unsaved edits.
    files: Vec<String>,
    /// Titles of tickets being set up, merged or cleaned up.
    tickets: Vec<String>,
}

impl AtStake {
    fn is_empty(&self) -> bool {
        self.agents.is_empty() && self.files.is_empty() && self.tickets.is_empty()
    }

    /// The alert's rows: each thing by name, long lists cut short.
    fn items(&self) -> Vec<(Lucide, String)> {
        type Group<'a> = (Lucide, &'a [String], fn(&str) -> String, &'static str);
        let groups: [Group; 3] = [
            (
                Lucide::LoaderCircle,
                &self.agents,
                |name| format!("“{name}” is working and will stop"),
                "working agents",
            ),
            (
                Lucide::GitMerge,
                &self.tickets,
                |name| format!("Girard is still working on the ticket “{name}”"),
                "tickets",
            ),
            (
                Lucide::FileText,
                &self.files,
                |name| format!("{name} has unsaved changes"),
                "unsaved files",
            ),
        ];
        let mut items = Vec::new();
        for (icon, names, describe, plural) in groups {
            // Never "and 1 more": the last row names it instead.
            let named = if names.len() > NAMED {
                NAMED - 1
            } else {
                names.len()
            };
            items.extend(names[..named].iter().map(|name| (icon, describe(name))));
            if names.len() > named {
                items.push((icon, format!("{} more {plural}", names.len() - named)));
            }
        }
        items
    }
}

impl Workspace {
    fn quit_stakes(&self, cx: &App) -> AtStake {
        let agents = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| s.is_working())
            .map(|s| s.record.title.clone())
            .collect();
        let files = self
            .settings
            .ui
            .canvas_tabs
            .values()
            .flat_map(|tabs| &tabs.tabs)
            .filter(|tab| self.canvas_tab_dirty(&tab.id, cx))
            .map(|tab| tab.label().to_string())
            .collect();
        let tickets = self
            .workflow
            .tickets
            .iter()
            .filter(|t| {
                self.workflow.ticket_operations.contains(&t.id)
                    || self.workflow.setup_runs.contains_key(&t.id)
            })
            .map(|t| t.title.clone())
            .collect();
        AtStake {
            agents,
            files,
            tickets,
        }
    }

    /// Quits, after asking when agents are at work or edits are unsaved.
    /// Asked again while the question shows, it quits: whoever closes the
    /// window twice, or a desktop that is logging out, means it.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::window_state::save(window, cx);
        let stakes = self.quit_stakes(cx);
        let asking = self.quit_question.upgrade().is_some();
        if asking || stakes.is_empty() {
            cx.quit();
            return;
        }
        // Lives as long as the alert, which drops its closure when it closes.
        let question = Rc::new(());
        self.quit_question = Rc::downgrade(&question);
        // The app menu and the Dock can quit from another window or app.
        window.activate_window();
        stakes
            .items()
            .into_iter()
            .fold(
                Confirm::new("Quit Girard?", "Quit"),
                |confirm, (icon, text)| confirm.item(icon, text),
            )
            .open(window, cx, move |_, cx| {
                let _asked = &question;
                cx.quit();
                true
            });
    }
}

#[cfg(test)]
mod tests {
    use super::{AtStake, Lucide};

    fn names(count: usize) -> Vec<String> {
        (1..=count).map(|n| format!("T{n}")).collect()
    }

    #[::core::prelude::v1::test]
    fn the_question_names_a_few_and_counts_the_rest() {
        assert!(AtStake::default().is_empty());
        let stakes = AtStake {
            agents: names(6),
            files: vec!["main.rs".into()],
            tickets: Vec::new(),
        };
        let items = stakes.items();
        assert_eq!(items.len(), 5);
        assert_eq!(items[0].1, "“T1” is working and will stop");
        assert_eq!(
            items[3],
            (Lucide::LoaderCircle, "3 more working agents".into())
        );
        assert_eq!(items[4].1, "main.rs has unsaved changes");
        // Four fit by name.
        let four = AtStake {
            agents: names(4),
            ..Default::default()
        };
        assert_eq!(four.items().len(), 4);
    }
}
