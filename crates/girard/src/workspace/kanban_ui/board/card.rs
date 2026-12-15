//! A board card: its surface, step button, menu, meta row and agent label.

use super::*;

pub(super) struct TicketPreview {
    pub(super) card: Arc<CardPresentation>,
    pub(super) size: Size<Pixels>,
    pub(super) focused: bool,
}

impl Render for TicketPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = card_surface(&self.card, self.focused, None, None, Edges::default(), cx)
            .w(self.size.width)
            .h(self.size.height);
        #[cfg(test)]
        let surface = surface.test_support();
        surface
    }
}

// Both presentations use precisely the same element tree and theme tokens.
// Inert preview actions keep their normal visual state, including disabled fills.
pub(super) fn card_surface(
    card: &CardPresentation,
    focused: bool,
    workspace: Option<WeakEntity<Workspace>>,
    spinners: Option<&SpinnerSlots>,
    edges: Edges,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    v_flex()
        .id(SharedString::from(if workspace.is_some() {
            format!("ticket-{}", card.id)
        } else {
            "ticket-preview".into()
        }))
        .relative()
        .w_full()
        .rounded(theme.radius_lg)
        .bg(theme.background)
        .text_color(theme.foreground)
        .border_1()
        .border_color(if focused {
            design::brand(cx).accent
        } else if card.autopilot {
            design::brand(cx).accent.opacity(0.55)
        } else {
            theme.border
        })
        .child(
            card.activity
                .band(card, step_button(card, workspace.clone(), cx), spinners, cx),
        )
        .child(
            v_flex()
                .gap_2()
                .p_3()
                .child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .font_semibold()
                                .line_clamp(2)
                                .child(card.title.clone()),
                        )
                        .when(card.flagged, |d| {
                            d.child(crate::workspace::flags::flag_mark(
                                format!("ticket-flag-{}", card.id),
                                cx,
                            ))
                        }),
                )
                .when_some(
                    card.git.as_ref().and_then(|git| git_row(&card.id, git, cx)),
                    |d, row| d.child(row),
                )
                .when(!card.state.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(if card.error.is_some() {
                                theme.danger
                            } else {
                                theme.muted_foreground
                            })
                            .child(card.state),
                    )
                })
                .when_some(card.error.clone(), |d, error| {
                    d.child(div().text_xs().text_color(theme.danger).child(error))
                })
                .child(meta_row(card, workspace, edges, cx)),
        )
}

/// Keeps a control from arming the parent card's drag, even when disabled.
pub(super) fn without_drag(control: impl IntoElement) -> Div {
    div()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(control)
}

/// The band's button for the card's next step, if it has one.
pub(super) fn step_button(
    card: &CardPresentation,
    workspace: Option<WeakEntity<Workspace>>,
    cx: &App,
) -> Option<AnyElement> {
    let action = card.step()?.clone();
    let mut button =
        design::band_button(SharedString::from(format!("ticket-step-{}", card.id)), cx)
            .label(action.step_label())
            .accessibility_label(action.label());
    if let Some(tooltip) = action_tooltip(card, &action) {
        button = button.tooltip(tooltip);
    }
    if let Some(workspace) = workspace {
        let id = card.id.clone();
        button = button.on_click(move |_, window, cx| {
            cx.stop_propagation();
            workspace
                .update(cx, |workspace, cx| {
                    run_card_action(workspace, &id, &action, window, cx)
                })
                .ok();
        });
    }
    Some(without_drag(button).into_any_element())
}

/// What moving a ticket at `from` to `to` does, as the board's and the
/// conversation's buttons explain it.
pub(in crate::workspace::kanban_ui) fn move_tooltip(from: Stage, to: Stage) -> &'static str {
    match to {
        _ if from.next() == Some(to) => "Move ticket to the next stage",
        Stage::Backlog => "Take the ticket out of the queue",
        Stage::Planning => "Start planning without queueing",
        _ => "Skip code review and merge",
    }
}

/// What the button or menu item of `action`, which is enabled, explains.
pub(super) fn action_tooltip(card: &CardPresentation, action: &CardAction) -> Option<String> {
    Some(match action {
        CardAction::Move(stage) => move_tooltip(card.stage, *stage).into(),
        CardAction::Answer => "Open the conversation to answer the agent".into(),
        CardAction::RetryReview => "Review the ticket's changes again".into(),
        CardAction::OpenReview => "Open the reviewer's conversation".into(),
        CardAction::RetrySetup => "Copy the files and run the worktree setup again".into(),
        CardAction::ContinueWithoutSetup => {
            "Start the agent without a finished worktree setup".into()
        }
        CardAction::StopSetup => "Stop the worktree setup script".into(),
        CardAction::RemoveWithoutTeardown => {
            "Remove the worktree without running its teardown".into()
        }
        CardAction::ShowProcesses => "See and end what still runs in the worktree".into(),
        CardAction::RetryMerge => "Retry the merge".into(),
        _ => return None,
    })
}

/// Why `action`, which is disabled, can't run.
pub(super) fn blocked_reason(card: &CardPresentation, action: &CardAction) -> Option<String> {
    match action {
        CardAction::Move(stage) => card.blocked_to(*stage),
        CardAction::RetryReview => card.review_blocked.clone(),
        CardAction::RetryMerge => card.retry_blocked.clone(),
        CardAction::Delete | CardAction::RetryDeletion => card.delete_blocked.clone(),
        CardAction::Answer => Some("Wait for the ticket deletion to finish".into()),
        CardAction::OpenReview => Some("The reviewer's conversation is gone".into()),
        _ => None,
    }
}

pub(super) fn run_card_action(
    workspace: &mut Workspace,
    id: &str,
    action: &CardAction,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    // Stage moves stay on the board; other actions open the chat.
    if matches!(
        action,
        CardAction::Move(_)
            | CardAction::Prepare
            | CardAction::RetryReview
            | CardAction::RetrySetup
            | CardAction::StopSetup
            | CardAction::RemoveWithoutTeardown
            | CardAction::ShowProcesses
    ) {
        workspace.workflow.background_tickets.insert(id.to_owned());
    } else {
        workspace.workflow.background_tickets.remove(id);
    }
    match action {
        CardAction::Delete | CardAction::RetryDeletion => workspace.delete_ticket(id, window, cx),
        CardAction::Move(stage) => workspace.transition_ticket(id, *stage, window, cx),
        CardAction::Prepare => workspace.run_ticket_operation(id, false, window, cx),
        CardAction::RetryMerge => workspace.start_merge_chat(id, window, cx),
        CardAction::ResumePlanning | CardAction::ResumeImplementation => {
            workspace.resume_ticket(id, window, cx)
        }
        CardAction::Answer => workspace.open_ticket(id, window, cx),
        CardAction::OpenReview => workspace.open_ticket_review(id, window, cx),
        CardAction::RetryReview => workspace.start_review(id, window, cx),
        CardAction::RetrySetup => workspace.start_worktree_setup(id, window, cx),
        CardAction::ContinueWithoutSetup => workspace.continue_without_setup(id, window, cx),
        CardAction::StopSetup => workspace.stop_worktree_setup(id, cx),
        CardAction::RemoveWithoutTeardown => workspace.remove_without_teardown(id, window, cx),
        CardAction::ShowProcesses => workspace.show_ticket_processes(id, cx),
    }
}

/// An action in a card's menu: whether it's disabled, and why.
pub(super) type MenuEntry = (CardAction, bool, Option<String>);

#[derive(Debug, PartialEq, Eq)]
pub(super) struct MenuEntries {
    /// The workflow actions the band doesn't offer.
    pub(super) others: Vec<MenuEntry>,
    pub(super) delete: Option<MenuEntry>,
}

pub(super) fn menu_entries(card: &CardPresentation) -> MenuEntries {
    let step = card.step();
    let (delete, others): (Vec<_>, Vec<_>) = card
        .actions
        .iter()
        .filter(|(action, _)| Some(action) != step)
        .map(|(action, disabled)| {
            let reason = disabled.then(|| blocked_reason(card, action)).flatten();
            (action.clone(), *disabled, reason)
        })
        .partition(|(action, ..)| action.is_delete());
    MenuEntries {
        others,
        delete: delete.into_iter().next(),
    }
}

/// Its menu's moves within the column, and why they can't run.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ReorderEntries {
    pub(super) top: bool,
    pub(super) bottom: bool,
    pub(super) blocked: Option<String>,
}

/// A move to where the card already is, or of another computer's ticket, is
/// left out; one that can't run now says why.
pub(super) fn reorder_entries(card: &CardPresentation, edges: Edges) -> ReorderEntries {
    ReorderEntries {
        top: !card.remote && !edges.first,
        bottom: !card.remote && !edges.last,
        blocked: card.reorder_blocked.clone(),
    }
}

/// A card's menu, from its ⋯ button or a right-click: the workflow actions the
/// band doesn't offer, Move to top or bottom of its column, Flag or Unflag,
/// then its delete action. A disabled item that has a reason ends in a muted
/// info icon whose tooltip says why.
pub(in crate::workspace::kanban_ui) fn card_menu(
    card: &CardPresentation,
    edges: Edges,
    workspace: WeakEntity<Workspace>,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    let (id, flagged) = (card.id.clone(), card.flagged);
    let reorder = reorder_entries(card, edges);
    let MenuEntries { others, delete } = menu_entries(card);
    move |mut menu, _, cx| {
        let item = |action: CardAction, item: PopupMenuItem| {
            let (workspace, id) = (workspace.clone(), id.clone());
            item.on_click(move |_, window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        run_card_action(workspace, &id, &action, window, cx)
                    })
                    .ok();
            })
        };
        for (action, disabled, reason) in &others {
            let entry = match reason {
                Some(reason) => blocked_item(action.label().into(), reason.into()),
                None => PopupMenuItem::new(action.label()).disabled(*disabled),
            };
            menu = menu.item(item(action.clone(), entry));
        }
        if !others.is_empty() {
            menu = menu.separator();
        }
        for (top, shown, label, icon) in [
            (true, reorder.top, "Move to top", Lucide::ArrowUpToLine),
            (
                false,
                reorder.bottom,
                "Move to bottom",
                Lucide::ArrowDownToLine,
            ),
        ] {
            if !shown {
                continue;
            }
            let (workspace, id) = (workspace.clone(), id.clone());
            let item = match &reorder.blocked {
                Some(reason) => blocked_item(label.into(), reason.into()),
                None => PopupMenuItem::new(label),
            }
            .icon(Icon::new(icon));
            menu = menu.item(item.on_click(move |_, window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        workspace.move_ticket_to_edge(&id, top, window, cx)
                    })
                    .ok();
            }));
        }
        let (flag_workspace, flag_id) = (workspace.clone(), id.clone());
        menu = menu.item(crate::workspace::flags::flag_menu_item(
            flagged,
            move |_, window, cx| {
                flag_workspace
                    .update(cx, |workspace, cx| {
                        workspace.set_ticket_flagged(&flag_id, !flagged, window, cx)
                    })
                    .ok();
            },
        ));
        // Read as the menu opens: the worktree comes and goes.
        let checkout = workspace
            .read_with(cx, |workspace, _| workspace.ticket_checkout(&id))
            .ok()
            .flatten();
        if checkout.is_some() || delete.is_some() {
            menu = menu.separator();
        }
        if let Some(checkout) = checkout {
            menu = checkout.add_to(menu);
        }
        let Some((action, disabled, reason)) = delete.clone() else {
            return menu;
        };
        menu.item(item(
            action.clone(),
            crate::design::danger_menu_item(
                delete_item_label(&action),
                disabled,
                reason.map(SharedString::from),
                cx,
            ),
        ))
    }
}

/// A disabled card menu item whose info icon gives `reason` on hover.
pub(super) fn blocked_item(label: SharedString, reason: SharedString) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        crate::design::blocked_menu_row(label.clone(), reason.clone(), cx)
    })
    .disabled(true)
}

/// The card menu's last item: Delete, whether the ticket is Done and goes at
/// once or asks first, or Retry deletion… once a deletion failed.
pub(super) fn delete_item_label(action: &CardAction) -> &'static str {
    match action {
        CardAction::RetryDeletion => "Retry deletion…",
        _ => "Delete",
    }
}

/// The card's last row: who runs it, its issue and pull request, then its
/// usage and menu at the trailing edge.
pub(super) fn meta_row(
    card: &CardPresentation,
    workspace: Option<WeakEntity<Workspace>>,
    edges: Edges,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let id = &card.id;
    let more = crate::design::compact_button(SharedString::from(format!("ticket-menu-{id}")))
        .size(px(20.))
        .min_w(px(20.))
        .ghost()
        .icon(Lucide::Ellipsis)
        .accessibility_label("More actions")
        .tooltip("More actions");
    let more = match workspace.clone() {
        Some(workspace) => more
            .dropdown_menu_with_anchor(Anchor::TopRight, card_menu(card, edges, workspace))
            .into_any_element(),
        None => more.into_any_element(),
    };
    let pull_request = card.pull_request.clone().map(|(number, url)| {
        without_drag(
            crate::design::compact_button(SharedString::from(format!("ticket-pr-{id}")))
                .h(px(20.))
                .px_1()
                .ml(px(-2.))
                .ghost()
                .text_color(theme.muted_foreground)
                .label(format!("PR #{number}"))
                .accessibility_label(format!("Open pull request #{number}"))
                .tooltip("Open the pull request on GitHub")
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    crate::launch::open_url(&url);
                }),
        )
        .flex_shrink_0()
    });
    let metadata = (!card.metadata.is_empty()).then(|| {
        // Only a remote ticket's is long.
        let (text, tooltip) = (card.metadata.clone(), card.metadata.clone());
        div()
            .id(SharedString::from(format!("ticket-metadata-{id}")))
            .min_w_0()
            .when(card.remote, |d| {
                d.truncate().tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
            })
            .when(!card.remote, |d| d.flex_shrink_0())
            .child(text)
    });
    // The trailing part takes a line of its own when the row can't hold both.
    h_flex()
        .flex_wrap()
        .gap_x_1p5()
        .items_center()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            h_flex()
                .min_w_0()
                .max_w_full()
                .min_h(px(20.))
                .gap_1p5()
                .when_some(card.agent.as_ref(), |d, agent| {
                    d.child(agent_label(id, agent, workspace, cx))
                })
                .when_some(metadata, |d, metadata| {
                    d.when(card.agent.is_some(), |d| {
                        d.child(div().flex_shrink_0().child("·"))
                    })
                    .child(metadata)
                })
                .when_some(pull_request, |d, pull_request| {
                    d.child(div().flex_shrink_0().child("·"))
                        .child(pull_request)
                })
                .when(card.attachments > 0, |d| {
                    let count = card.attachments;
                    let after = card.agent.is_some()
                        || !card.metadata.is_empty()
                        || card.pull_request.is_some();
                    d.when(after, |d| d.child(div().flex_shrink_0().child("·")))
                        .child(attachment_count(id, count))
                }),
        )
        .child(
            h_flex()
                .ml_auto()
                .min_h(px(20.))
                .gap_1p5()
                .when_some(card.usage.as_ref(), |d, usage| {
                    d.child(
                        usage.compact_label(SharedString::from(format!("ticket-usage-{id}")), cx),
                    )
                })
                .child(without_drag(more)),
        )
}

/// Leaves a long agent name room for the usage and menu beside it.
pub(super) const AGENT_MAX_WIDTH: f32 = 160.;

/// A paperclip and how many files the card's ticket carries.
pub(super) fn attachment_count(id: &str, count: usize) -> impl IntoElement {
    let text = match count {
        1 => "1 attachment".to_string(),
        n => format!("{n} attachments"),
    };
    h_flex()
        .id(SharedString::from(format!("ticket-attachments-{id}")))
        .flex_shrink_0()
        .gap_0p5()
        .child(Icon::new(Lucide::Paperclip).xsmall())
        .child(count.to_string())
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
        })
}

/// Who runs the ticket: the card's picker in To Do, where the drag preview
/// shows its button alone, and otherwise plain text.
pub(super) fn agent_label(
    card_id: &str,
    agent: &CardAgent,
    workspace: Option<WeakEntity<Workspace>>,
    cx: &App,
) -> AnyElement {
    let id = SharedString::from(format!("ticket-agent-{card_id}"));
    if !agent.editable {
        return h_flex()
            .id(id)
            .min_w_0()
            .max_w(px(AGENT_MAX_WIDTH))
            .gap_1()
            .child(agent_picker::choice_icon(agent.icon.clone(), px(14.)))
            .child(div().min_w_0().truncate().child(agent.label.clone()))
            .tooltip(|window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(
                    "Change the agent while the ticket is in To Do",
                )
                .build(window, cx)
            })
            .into_any_element();
    }
    let live = workspace.and_then(|weak| Some((weak.upgrade()?, weak)));
    let picker = match live {
        Some((entity, weak)) => {
            let ticket = card_id.to_string();
            AgentPicker::new(
                id,
                agent.agent.clone(),
                crate::agents::try_hub(cx).as_ref(),
                cx,
            )
            .custom(entity.read(cx).hub.clone(), agent.custom.clone())
            .ghost()
            .compact()
            .on_select({
                let (weak, ticket) = (weak.clone(), ticket.clone());
                move |id, window, cx| {
                    weak.update(cx, |this, cx| {
                        this.set_ticket_agent(&ticket, AgentChoice::Agent(id), window, cx)
                    })
                    .ok();
                }
            })
            .on_custom(move |pick, window, cx| {
                weak.update(cx, |this, cx| {
                    this.set_ticket_agent(&ticket, AgentChoice::Custom(pick.clone()), window, cx)
                })
                .ok();
            })
            .into_any_element()
        }
        // The drag preview looks like the live picker.
        None => agent_picker::compact_button(id, agent.label.clone(), agent.icon.clone())
            .ghost()
            .dropdown_caret(true)
            .into_any_element(),
    };
    // Keep the picker from arming a drag; the rest of the row still can.
    // Out by the button's padding, so its icon lines up with the title.
    without_drag(picker)
        .min_w_0()
        .max_w(px(AGENT_MAX_WIDTH))
        .ml(px(-4.))
        .into_any_element()
}

impl Board {
    pub(super) fn render_card(
        &self,
        card: Arc<CardPresentation>,
        edges: Edges,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let arrival = self
            .arrived
            .get(&card.id)
            .map_or(1., |born| crate::motion::arrival(*born, window, cx));
        let focus = self.focus[&card.id].clone();
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let bounds_capture = bounds.clone();
        let workspace = self.workspace.clone();
        let id = card.id.clone();
        let mut surface = card_surface(
            &card,
            focus.is_focused(window),
            Some(self.workspace.clone()),
            Some(&self.spinner_slots),
            edges,
            cx,
        )
        .track_focus(&focus)
        .tab_stop(true)
        .cursor_pointer()
        .focus({
            let color = design::brand(cx).accent;
            move |style| style.border_color(color)
        })
        .on_click(move |_, window, cx| {
            workspace
                .update(cx, |workspace, cx| workspace.open_ticket(&id, window, cx))
                .ok();
        })
        .child(
            canvas(
                move |bounds, _, _| bounds_capture.set(bounds),
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
        if !card.working && card.reorder_blocked.is_none() {
            let drag = DragTicket {
                project: self.model.project.clone(),
                card: card.clone(),
            };
            surface = ticket_drag::draggable(surface, drag, cx, move |drag, window| {
                TicketPreview {
                    card: drag.card.clone(),
                    // The measurement canvas fills the padding box, excluding the 1px border.
                    size: bounds.get().size + size(px(2.), px(2.)),
                    focused: focus.is_focused(window),
                }
            });
        }
        let insert_before = self.drag.lands_before(&card.id);
        #[cfg(test)]
        let surface = surface.test_support().track_focus(&self.focus[&card.id]);
        crate::motion::arrive(div(), arrival)
            .relative()
            .pb_2()
            .child(surface.context_menu(card_menu(&card, edges, self.workspace.clone())))
            .when(insert_before, |d| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(px(2.))
                        .bg(design::brand(cx).accent),
                )
            })
            .into_any_element()
    }
}
