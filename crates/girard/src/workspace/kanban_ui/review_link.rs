//! The one-click links between a ticket's conversation and its code review's:
//! over the ticket's composer a card that follows the reviewer live, and over
//! the reviewer's a bar that leads back.
use super::*;
use crate::design::px;
use crate::{
    chat,
    design::{self, SpinnerView},
    kanban::Review,
    session::{Activity, tool_parts, tool_summary},
    store::{ChatItem, Decision},
    text::{format_elapsed, one_line},
};

/// How many of the reviewer's latest steps the card lists.
const STEPS: usize = 3;

/// What a ticket's conversation says about its code review, until the
/// findings join it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReviewState {
    Starting,
    Running,
    /// The reviewer asks for something.
    Waiting,
    /// It stopped without findings, and why.
    Failed(String),
    /// This many findings join the chat once the ticket's agent is between
    /// turns.
    Held(usize),
}

impl ReviewState {
    /// Whether `ticket` has a state at all, which its reviewer doesn't
    /// change.
    fn exists(ticket: &Ticket) -> bool {
        ticket.stage == Stage::CodeReview
            && !ticket.remote
            && !ticket.deletion_pending
            && ticket.review.as_ref().is_some_and(|r| {
                matches!(r.status, ReviewStatus::Running | ReviewStatus::Failed) || r.held.is_some()
            })
    }

    /// `operation` is whether one runs on the ticket, such as collecting its
    /// changes for the reviewer.
    fn of(ticket: &Ticket, reviewer: Option<&Session>, operation: bool) -> Option<Self> {
        if !Self::exists(ticket) {
            return None;
        }
        let Review {
            status,
            error,
            held,
            ..
        } = ticket.review.as_ref()?;
        match status {
            ReviewStatus::Running if operation => Some(Self::Starting),
            ReviewStatus::Running if review::reviewer_idle(reviewer) => Some(Self::Failed(
                "The reviewer stopped without returning findings".into(),
            )),
            ReviewStatus::Running => Some(match reviewer {
                Some(s) if s.status() == Status::NeedsInput => Self::Waiting,
                Some(s) if !s.is_working() && s.preparing_container() => Self::Starting,
                _ => Self::Running,
            }),
            ReviewStatus::Failed => {
                Some(Self::Failed(error.clone().unwrap_or_else(|| {
                    "Open the review to see what happened".into()
                })))
            }
            ReviewStatus::Findings | ReviewStatus::Sent | ReviewStatus::Dismissed => {
                held.as_ref().map(|(_, items)| Self::Held(items.len()))
            }
        }
    }

    /// Why it failed, if it did.
    fn reason(&self) -> Option<&str> {
        match self {
            Self::Failed(reason) => Some(reason),
            _ => None,
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Starting => "Starting code review…".into(),
            Self::Running => "Code review in progress".into(),
            Self::Waiting => "Code review is waiting for you".into(),
            Self::Failed(_) => "Code review failed".into(),
            Self::Held(0) => "Code review found no problems".into(),
            Self::Held(1) => "Code review has 1 finding".into(),
            Self::Held(n) => format!("Code review has {n} findings"),
        }
    }
}

/// Something the reviewer did, or asks to do.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Step {
    icon: Lucide,
    name: String,
    detail: String,
}

impl Step {
    fn tool(name: &str, input: &serde_json::Value) -> Self {
        Self {
            icon: match name {
                "Bash" => Lucide::Terminal,
                "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => Lucide::FileText,
                "Glob" | "Grep" | "ToolSearch" => Lucide::Search,
                "WebFetch" | "WebSearch" => Lucide::Globe,
                _ => Lucide::Wrench,
            },
            name: tool_parts(name).1.to_string(),
            detail: one_line(&tool_summary(name, input), 110),
        }
    }
}

/// The last [`STEPS`] things the reviewer did this turn, oldest first,
/// without what its sub-agents did. What it waits for comes last, in place of
/// the call it asks about.
fn latest_steps<'a>(items: impl DoubleEndedIterator<Item = &'a ChatItem>) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut asked = None;
    for item in items.rev() {
        match item {
            ChatItem::User { .. } => break,
            ChatItem::Permission {
                tool_name,
                input,
                decision: Decision::Pending,
                ..
            } => {
                let step = Step::tool(tool_name, input);
                asked = Some(step.clone());
                steps.push(Step {
                    name: format!("Wants to use {}", step.name),
                    ..step
                });
            }
            ChatItem::Question {
                input,
                decision: Decision::Pending,
                ..
            } => steps.push(Step {
                icon: Lucide::MessageCircleQuestionMark,
                name: "Asks".into(),
                detail: one_line(
                    input["questions"][0]["question"]
                        .as_str()
                        .unwrap_or_default(),
                    110,
                ),
            }),
            ChatItem::Tool {
                name,
                input,
                result,
                nested: false,
                ..
            } => {
                let step = Step::tool(name, input);
                if result.is_some() || asked.as_ref() != Some(&step) {
                    steps.push(step);
                }
            }
            _ => {}
        }
        if steps.len() == STEPS {
            break;
        }
    }
    steps.reverse();
    steps
}

/// The card over a ticket's composer while its code review is under way. A
/// view of its own, which reads the reviewer so the workspace needn't. The
/// turn clock of the reviewer's session draws it again every second, also
/// while it waits for you, which moves the time.
pub(in crate::workspace) struct ReviewPeek {
    workspace: WeakEntity<Workspace>,
    ticket: String,
    /// Turns without drawing the card again.
    spinner: Entity<SpinnerView>,
    /// How often it was drawn.
    #[cfg(test)]
    pub(in crate::workspace) drawn: usize,
}

impl ReviewPeek {
    fn open(&self, window: &mut Window, cx: &mut App) {
        self.workspace
            .update(cx, |w, cx| w.open_ticket_review(&self.ticket, window, cx))
            .ok();
    }
}

impl Render for ReviewPeek {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.drawn += 1;
        }
        // Read through the app on every drawing, so a change to the ticket
        // or its reviewer redraws this.
        let shown = self.workspace.upgrade().and_then(|workspace| {
            let w = workspace.read(cx);
            let ticket = w.workflow.tickets.iter().find(|t| t.id == self.ticket)?;
            let operation = w.workflow.ticket_operations.contains(&ticket.id);
            let reviewer = w.reviewer_session(ticket, cx);
            let state = ReviewState::of(ticket, reviewer.as_ref().map(|s| s.read(cx)), operation)?;
            let retry = matches!(state, ReviewState::Failed(_)).then(|| {
                if operation {
                    Some("Wait for the ticket operation to finish")
                } else {
                    w.review_block_reason(cx)
                }
            });
            Some((state, reviewer, retry))
        });
        let Some((state, reviewer, retry)) = shown else {
            return div().into_any_element();
        };

        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let waiting = state == ReviewState::Waiting;
        let s = reviewer.as_ref().map(|s| s.read(cx));
        let turn = s.and_then(Session::turn_indicator);
        let name = s.map(|s| {
            let setup = &s.record.setup;
            let agent = setup.agent.as_deref().and_then(|id| {
                let hub = crate::agents::try_hub(cx)?;
                Some(hub.read(cx).get(id)?.name().to_string())
            });
            let harness = setup.harness.label();
            match agent {
                Some(agent) => format!("{agent} · {harness}"),
                None => harness.to_string(),
            }
        });
        let detail = match &state {
            // On a line of its own, where there's room to say it.
            ReviewState::Failed(_) => String::new(),
            ReviewState::Held(_) => "Shown here when this turn ends".into(),
            _ => {
                // What it does between steps; the steps say the rest.
                let doing = turn.as_ref().and_then(|t| match &t.activity {
                    Activity::Thinking | Activity::Writing => Some(t.activity.label()),
                    _ => None,
                });
                name.into_iter()
                    .chain(doing)
                    .collect::<Vec<_>>()
                    .join(" · ")
            }
        };
        let steps = match state {
            ReviewState::Running | ReviewState::Waiting => s
                .map(|s| latest_steps(s.record.items.iter()))
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let elapsed = turn
            .filter(|_| {
                matches!(
                    state,
                    ReviewState::Starting | ReviewState::Running | ReviewState::Waiting
                )
            })
            .map(|t| format_elapsed(t.elapsed));

        let mark = match &state {
            ReviewState::Starting | ReviewState::Running => self.spinner.clone().into_any_element(),
            ReviewState::Waiting => design::waiting_ring(cx).into_any_element(),
            ReviewState::Failed(_) => Icon::new(Lucide::CircleAlert)
                .xsmall()
                .text_color(theme.danger)
                .into_any_element(),
            ReviewState::Held(_) => Icon::new(Lucide::ListChecks)
                .xsmall()
                .text_color(brand.accent_text)
                .into_any_element(),
        };
        let retry = retry.map(|blocked| {
            design::compact_button("review-peek-retry")
                .primary()
                .flex_shrink_0()
                .icon(Icon::new(Lucide::RotateCcw).xsmall())
                .label("Retry")
                .disabled(blocked.is_some())
                .tooltip(blocked.unwrap_or("Run the code review again"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.workspace
                        .update(cx, |w, cx| w.start_review(&this.ticket, window, cx))
                        .ok();
                }))
        });
        let open = reviewer.is_some().then(|| {
            let button = design::compact_button("review-peek-open")
                .flex_shrink_0()
                .label(if waiting { "Answer" } else { "Open review" })
                .tooltip_with_action("Open the code review", &crate::ToggleCodeReview, None)
                .on_click(cx.listener(|this, _, window, cx| this.open(window, cx)));
            if waiting {
                button.primary()
            } else {
                button.secondary()
            }
        });

        let head = h_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .w(px(14.))
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .child(mark),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .child(state.title()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail),
            )
            .children(elapsed.map(|elapsed| {
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(elapsed)
            }))
            .child(
                // A click on these, a disabled one too, isn't on the card.
                h_flex()
                    .id("review-peek-actions")
                    .flex_shrink_0()
                    .gap_1()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .children(retry)
                    .children(open),
            );
        let last = steps.len().saturating_sub(1);
        let steps = steps.into_iter().enumerate().map(|(ix, step)| {
            h_flex()
                .h(px(22.))
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .when(ix < last, |d| d.opacity(0.7))
                .child(Icon::new(step.icon).size(px(12.)).flex_shrink_0())
                .child(
                    div()
                        .flex_shrink_0()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(step.name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .child(step.detail),
                )
        });
        let steps: Vec<_> = steps.collect();
        chat::card(&theme, waiting, cx)
            .id("review-peek")
            .gap_1()
            .py_2()
            .text_sm()
            .when(reviewer.is_some(), |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme.muted.opacity(0.5)))
                    .on_click(cx.listener(|this, _, window, cx| this.open(window, cx)))
            })
            .child(head)
            .when_some(state.reason(), |d, reason| {
                d.child(
                    div()
                        .pl(px(22.))
                        .pb_1()
                        .line_clamp(3)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(reason.to_owned()),
                )
            })
            .when(!steps.is_empty(), |d| {
                d.child(v_flex().w_full().pl(px(22.)).children(steps))
            })
            .test_support()
            .into_any_element()
    }
}

/// The other conversation of the ticket on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::workspace) enum OtherSide {
    /// Its code review's, by the ticket.
    Review(String),
    /// The ticket's own, from its code review.
    Ticket(String),
}

impl OtherSide {
    /// What the command palette calls going there.
    pub(in crate::workspace) fn action(&self) -> &'static str {
        match self {
            Self::Review(_) => "Open code review",
            Self::Ticket(_) => "Open ticket conversation",
        }
    }
}

impl Workspace {
    /// What leads from `session` to the other conversation of its ticket,
    /// over its composer: the code review's card, or the way back from it.
    pub(in crate::workspace) fn render_review_link(
        &mut self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let record = &session.read(cx).record;
        if let Some(ticket) = self.review_ticket(record).filter(|t| !t.remote) {
            return self
                .ticket_session(ticket, cx)
                .is_some()
                .then(|| self.render_review_back(ticket, cx));
        }
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == record.id)?;
        // The card reads the reviewer itself.
        if !ReviewState::exists(ticket) {
            return None;
        }
        let id = ticket.id.clone();
        let peek = match &self.review_peek {
            Some(peek) if peek.read(cx).ticket == id => peek.clone(),
            _ => {
                let workspace = cx.weak_entity();
                let peek = cx.new(|cx| ReviewPeek {
                    workspace,
                    ticket: id,
                    spinner: cx.new(|_| SpinnerView::new(None)),
                    #[cfg(test)]
                    drawn: 0,
                });
                self.review_peek = Some(peek.clone());
                peek
            }
        };
        Some(peek.into_any_element())
    }

    fn render_review_back(&self, ticket: &Ticket, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let next = match ticket.review.as_ref().map(|r| r.status) {
            Some(ReviewStatus::Running) => " · findings will be listed there",
            Some(ReviewStatus::Findings) => " · choose the findings to fix there",
            _ => "",
        };
        let open = |id: &str| {
            let id = id.to_string();
            cx.listener(move |this, _: &ClickEvent, window, cx| this.open_ticket(&id, window, cx))
        };
        h_flex()
            .id("review-back")
            .w_full()
            .h(px(40.))
            .gap_2()
            .pl_3()
            .pr(px(5.))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_sm()
            .cursor_pointer()
            .hover(|s| s.bg(theme.muted.opacity(0.5)))
            .on_click(open(&ticket.id))
            .child(
                Icon::new(Lucide::ChevronLeft)
                    .xsmall()
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_semibold()
                    .child(ticket.title.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("In {}{next}", ticket.stage.label())),
            )
            .child(
                div()
                    .id("review-back-action")
                    .flex_shrink_0()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        design::compact_button("review-back-open")
                            .secondary()
                            .label("Back to ticket")
                            .tooltip_with_action(
                                "Open the ticket's conversation",
                                &crate::ToggleCodeReview,
                                None,
                            )
                            .on_click(open(&ticket.id)),
                    ),
            )
            .test_support()
            .into_any_element()
    }

    /// Where the shortcut leads from the conversation on screen, if it is a
    /// ticket's or its code review's and the other one exists. A ticket that
    /// runs elsewhere has neither here.
    pub(in crate::workspace) fn other_side(&self, cx: &App) -> Option<OtherSide> {
        if self.settings.active_board.is_some()
            || self.settings.home.open
            || self.settings.all_boards.open
            || self.remote_view.is_some()
        {
            return None;
        }
        let record = &self.active.as_ref()?.read(cx).record;
        if let Some(ticket) = self.review_ticket(record).filter(|t| !t.remote) {
            self.ticket_session(ticket, cx)?;
            return Some(OtherSide::Ticket(ticket.id.clone()));
        }
        let ticket = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == record.id && !t.remote)?;
        self.reviewer_session(ticket, cx)?;
        Some(OtherSide::Review(ticket.id.clone()))
    }

    /// Flips between a ticket's conversation and its code review's.
    pub(crate) fn toggle_code_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        match self.other_side(cx) {
            Some(OtherSide::Review(id)) => self.open_ticket_review(&id, window, cx),
            Some(OtherSide::Ticket(id)) => self.open_ticket(&id, window, cx),
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ReviewItem;
    use serde_json::json;

    fn ticket(status: ReviewStatus) -> Ticket {
        let project = ProjectRecord::new("Girard".into(), "/tmp".into());
        let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
        ticket.stage = Stage::CodeReview;
        let mut review = Review::running("reviewer".into());
        review.status = status;
        ticket.review = Some(review);
        ticket
    }

    #[::core::prelude::v1::test]
    fn the_state_follows_the_review_until_its_findings_arrive() {
        let state = |t: &Ticket, operation| ReviewState::of(t, None, operation);
        let running = ticket(ReviewStatus::Running);
        assert_eq!(state(&running, true), Some(ReviewState::Starting));
        // No reviewer at work: it stopped without findings.
        assert!(matches!(
            state(&running, false),
            Some(ReviewState::Failed(_))
        ));

        let mut failed = ticket(ReviewStatus::Failed);
        failed.review.as_mut().unwrap().error = Some("No changes".into());
        assert_eq!(
            state(&failed, false),
            Some(ReviewState::Failed("No changes".into()))
        );

        for status in [
            ReviewStatus::Findings,
            ReviewStatus::Sent,
            ReviewStatus::Dismissed,
        ] {
            assert_eq!(state(&ticket(status), false), None, "{status:?}");
        }
        // Findings the ticket's agent has yet to make room for.
        let mut held = ticket(ReviewStatus::Findings);
        held.review.as_mut().unwrap().held = Some((
            "Codex".into(),
            vec![ReviewItem {
                checked: true,
                text: "Fix it".into(),
                severity: None,
            }],
        ));
        let one = state(&held, false).unwrap();
        assert_eq!(one, ReviewState::Held(1));
        assert_eq!(one.title(), "Code review has 1 finding");
        assert_eq!(
            ReviewState::Held(0).title(),
            "Code review found no problems"
        );
    }

    #[::core::prelude::v1::test]
    fn only_a_local_ticket_in_code_review_has_a_state() {
        for stage in [Stage::InProgress, Stage::Merge, Stage::Done] {
            let mut t = ticket(ReviewStatus::Running);
            t.stage = stage;
            assert_eq!(ReviewState::of(&t, None, true), None, "{stage:?}");
        }
        let mut remote = ticket(ReviewStatus::Running);
        remote.remote = true;
        assert_eq!(ReviewState::of(&remote, None, true), None);
        let mut deleting = ticket(ReviewStatus::Running);
        deleting.deletion_pending = true;
        assert_eq!(ReviewState::of(&deleting, None, true), None);
        let mut unreviewed = ticket(ReviewStatus::Running);
        unreviewed.review = None;
        assert_eq!(ReviewState::of(&unreviewed, None, true), None);
    }

    fn tool(name: &str, input: serde_json::Value, done: bool) -> ChatItem {
        ChatItem::Tool {
            id: String::new(),
            name: name.into(),
            input,
            result: done.then(String::new),
            images: Vec::new(),
            is_error: false,
            nested: false,
            edit: None,
        }
    }

    #[::core::prelude::v1::test]
    fn the_latest_steps_end_with_what_the_reviewer_asks() {
        let user = || ChatItem::User {
            text: "/code-review".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        };
        let items = vec![
            tool("Bash", json!({"command": "earlier turn"}), true),
            user(),
            tool("Read", json!({"file_path": "a.rs"}), true),
            tool("Read", json!({"file_path": "b.rs"}), true),
            tool("mcp__docs__lookup", json!({}), true),
            tool("Bash", json!({"command": "cargo test"}), false),
        ];
        let names = |items: &[ChatItem]| {
            latest_steps(items.iter())
                .into_iter()
                .map(|s| format!("{} {}", s.name, s.detail))
                .collect::<Vec<_>>()
        };
        let shown = names(&items);
        assert_eq!(shown.len(), STEPS);
        assert_eq!(shown[0], "Read b.rs");
        assert!(shown[1].starts_with("lookup"), "{shown:?}");
        assert_eq!(shown[2], "Bash cargo test");

        // The call it asks about isn't listed twice.
        let mut asking = items.clone();
        asking.push(ChatItem::Permission {
            request_id: "1".into(),
            tool_name: "Bash".into(),
            input: json!({"command": "cargo test"}),
            reason: None,
            suggestions: json!([]),
            mcp_server: None,
            decision: Decision::Pending,
        });
        let shown = names(&asking);
        assert_eq!(shown[0], "Read b.rs");
        assert_eq!(shown[2], "Wants to use Bash cargo test");

        // What a sub-agent does is its own; the call that runs it counts.
        let mut delegating = items[..3].to_vec();
        delegating.push(tool("Task", json!({"description": "Check"}), false));
        for file in ["c.rs", "d.rs", "e.rs"] {
            let mut step = tool("Read", json!({ "file_path": file }), true);
            if let ChatItem::Tool { nested, .. } = &mut step {
                *nested = true;
            }
            delegating.push(step);
        }
        assert_eq!(names(&delegating), ["Read a.rs", "Task Check"]);

        // Only this turn's steps count.
        assert!(names(&[items[0].clone(), user()]).is_empty());
    }
}
