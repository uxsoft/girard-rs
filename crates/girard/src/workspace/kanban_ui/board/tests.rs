use super::*;
use crate::test_support::{HeadlessExt as _, preview_cx, preview_output};

/// A header whose meter shows nothing and samples nothing.
fn test_header(cx: &mut App) -> MainHeader {
    MainHeader::fixed(Default::default(), cx)
}

#[::core::prelude::v1::test]
fn only_long_branches_are_shortened() {
    assert_eq!(short_branch("origin/master"), "origin/master");
    assert_eq!(short_branch(&"é".repeat(28)), "é".repeat(28));
    assert_eq!(
        short_branch(&"é".repeat(29)),
        format!("{}…", "é".repeat(27))
    );
}

#[::core::prelude::v1::test]
fn git_parts_leave_out_zeros_and_name_conflicts() {
    let text = |git: &crate::kanban::GitStatus| {
        git_parts(git)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut git = crate::kanban::GitStatus::default();
    git.target = "origin/main".into();
    git.fetched = true;
    git.conflicts = Some(Vec::new());
    assert!(git_parts(&git).is_empty());
    git.behind = 5;
    git.removed = 40;
    assert_eq!(text(&git), "↓5 · \u{2212}40");
    git.ahead = 3;
    git.added = 120;
    git.uncommitted = 2;
    git.conflicts = Some(vec!["file.txt".into()]);
    assert_eq!(
        text(&git),
        "↑3 ↓5 · +120 \u{2212}40 · 2 uncommitted · Conflicts with origin/main"
    );
    let tones: Vec<_> = git_parts(&git).into_iter().map(|(_, tone)| tone).collect();
    assert_eq!(tones[3], Tone::Added);
    assert_eq!(tones[4], Tone::Removed);
    assert_eq!(tones.last(), Some(&Tone::Warning));
    let tooltip = git_tooltip(&git);
    assert!(tooltip.starts_with("Compared with origin/main, as last fetched\n"));
    assert!(tooltip.contains("↓ 5 commits on origin/main not merged in yet"));
    assert!(tooltip.ends_with("Merging origin/main in would conflict in file.txt"));
    git.conflicts = None;
    git.fetched = false;
    assert!(git_tooltip(&git).starts_with("Compared with origin/main\n"));
    assert!(git_tooltip(&git).ends_with("is unknown"));
}

pub(in super::super) fn card(id: &str, stage: Stage) -> Arc<CardPresentation> {
    Arc::new(CardPresentation {
        id: id.into(),
        title: "Example".into(),
        metadata: "Codex".into(),
        stage,
        state: "",
        activity: ActivityPresentation {
            activity: TicketActivity::Idle,
            tooltip: "No work is running".into(),
        },
        age: None,
        error: None,
        working: false,
        remote: false,
        delete_blocked: None,
        move_blocked: None,
        skip_blocked: None,
        review_blocked: None,
        retry_blocked: None,
        actions: vec![],
        flagged: false,
        usage: None,
        pull_request: None,
        agent: None,
        git: None,
        queue: None,
        autopilot: false,
        reorder_blocked: None,
        attachments: 0,
    })
}

fn step_of(
    stage: Stage,
    activity: TicketActivity,
    actions: Vec<(CardAction, bool)>,
) -> Option<CardAction> {
    let mut presented = (*card("ticket", stage)).clone();
    presented.activity.activity = activity;
    presented.actions = actions;
    presented.step().cloned()
}

#[::core::prelude::v1::test]
fn the_band_offers_one_next_step() {
    use CardAction::*;
    use TicketActivity::*;
    let delete = (Delete, false);
    assert_eq!(
        step_of(
            Stage::Todo,
            Idle,
            vec![delete.clone(), (Move(Stage::Planning), false)]
        ),
        Some(Move(Stage::Planning))
    );
    // A waiting agent comes before moving on.
    assert_eq!(
        step_of(
            Stage::Planning,
            Waiting,
            vec![
                delete.clone(),
                (Answer, false),
                (Move(Stage::InProgress), true)
            ]
        ),
        Some(Answer)
    );
    // Findings wait in the review, though the move comes first.
    let findings = vec![
        delete.clone(),
        (Move(Stage::Merge), false),
        (OpenReview, false),
    ];
    assert_eq!(
        step_of(Stage::CodeReview, Waiting, findings.clone()),
        Some(OpenReview)
    );
    assert_eq!(
        step_of(Stage::CodeReview, Ready, findings),
        Some(Move(Stage::Merge))
    );
    // A running review is still worth opening while its move is blocked.
    assert_eq!(
        step_of(
            Stage::CodeReview,
            Working,
            vec![
                delete.clone(),
                (Move(Stage::Merge), true),
                (OpenReview, false)
            ]
        ),
        Some(OpenReview)
    );
    // Blocked actions are skipped, and plain delete is never offered.
    assert_eq!(
        step_of(
            Stage::InProgress,
            Working,
            vec![
                delete.clone(),
                (Move(Stage::CodeReview), true),
                (Move(Stage::Merge), true)
            ]
        ),
        None
    );
    // Only the skip is open once the ticket has been reviewed.
    assert_eq!(
        step_of(
            Stage::InProgress,
            Ready,
            vec![
                delete.clone(),
                (Move(Stage::CodeReview), true),
                (Move(Stage::Merge), false)
            ]
        ),
        Some(Move(Stage::Merge))
    );
    assert_eq!(
        step_of(Stage::Done, Done, vec![delete, (OpenReview, false)]),
        None
    );
}

#[::core::prelude::v1::test]
fn recovering_comes_before_moving_on() {
    use CardAction::*;
    use TicketActivity::*;
    let delete = (Delete, false);
    // A failed or stalled review doesn't offer to merge unreviewed code.
    assert_eq!(
        step_of(
            Stage::CodeReview,
            Error,
            vec![
                delete.clone(),
                (Move(Stage::Merge), false),
                (RetryReview, false)
            ]
        ),
        Some(RetryReview)
    );
    // Nor while the retry is blocked.
    assert_eq!(
        step_of(
            Stage::CodeReview,
            Error,
            vec![
                delete.clone(),
                (Move(Stage::Merge), false),
                (RetryReview, true)
            ]
        ),
        None
    );
    // A session stopped in plan mode has implemented nothing to review.
    assert_eq!(
        step_of(
            Stage::InProgress,
            Idle,
            vec![
                delete.clone(),
                (Move(Stage::CodeReview), false),
                (Move(Stage::Merge), false),
                (ResumeImplementation, false)
            ]
        ),
        Some(ResumeImplementation)
    );
    // Findings that can't be opened don't offer to merge past them.
    assert_eq!(
        step_of(
            Stage::CodeReview,
            Waiting,
            vec![delete, (Move(Stage::Merge), false), (OpenReview, true)]
        ),
        None
    );
}

#[::core::prelude::v1::test]
fn the_band_retries_a_deletion_and_never_skips_a_teardown() {
    use CardAction::*;
    use TicketActivity::*;
    assert_eq!(
        step_of(
            Stage::InProgress,
            Error,
            vec![(RetryDeletion, false), (RemoveWithoutTeardown, false)]
        ),
        Some(RetryDeletion)
    );
    assert_eq!(
        step_of(
            Stage::InProgress,
            Error,
            vec![(RetryDeletion, true), (RemoveWithoutTeardown, false)]
        ),
        None
    );
    assert_eq!(
        step_of(
            Stage::Merge,
            Error,
            vec![
                (Delete, false),
                (RetryMerge, false),
                (RemoveWithoutTeardown, false)
            ]
        ),
        Some(RetryMerge)
    );
}

#[::core::prelude::v1::test]
fn the_band_only_explains_a_missing_step() {
    use CardAction::*;
    use TicketActivity::*;
    let presented = |stage, activity, actions, change: fn(&mut CardPresentation)| {
        let mut card = (*card("ticket", stage)).clone();
        card.activity.activity = activity;
        card.actions = actions;
        change(&mut card);
        card
    };
    // A failed merge's retry is open: "advances automatically" says nothing.
    let merge = presented(Stage::Merge, Error, vec![(RetryMerge, false)], |c| {
        c.move_blocked = Some("This stage advances automatically".into());
    });
    assert_eq!(merge.blocked_note(), None);
    // The skip is open: that the ticket has been reviewed doesn't matter.
    let reviewed = presented(
        Stage::InProgress,
        Ready,
        vec![(Move(Stage::CodeReview), true), (Move(Stage::Merge), false)],
        |c| c.move_blocked = Some("This ticket has already been reviewed".into()),
    );
    assert_eq!(reviewed.blocked_note(), None);
    let blocked = presented(
        Stage::Todo,
        Idle,
        vec![(Move(Stage::Planning), true)],
        |c| {
            c.move_blocked = Some("Choose a model".into());
        },
    );
    assert_eq!(blocked.blocked_note().as_deref(), Some("Choose a model"));
    // Nor does it say what the activity already says.
    let same = presented(
        Stage::Todo,
        Idle,
        vec![(Move(Stage::Planning), true)],
        |c| {
            c.move_blocked = Some(c.activity.tooltip.clone());
        },
    );
    assert_eq!(same.blocked_note(), None);
    // A blocked delete isn't why nothing is offered.
    let done = presented(Stage::Done, Done, vec![(Delete, true)], |c| {
        c.delete_blocked = Some("Busy".into());
    });
    assert_eq!(done.blocked_note(), None);
    // Findings that can't be opened say so.
    let gone = presented(
        Stage::CodeReview,
        Waiting,
        vec![(Move(Stage::Merge), false), (OpenReview, true)],
        |_| {},
    );
    assert_eq!(
        gone.blocked_note().as_deref(),
        Some("The reviewer's conversation is gone")
    );
}

#[::core::prelude::v1::test]
fn the_menu_lists_what_the_band_does_not_with_reasons() {
    use CardAction::*;
    use TicketActivity::*;
    let mut presented = (*card("ticket", Stage::InProgress)).clone();
    presented.activity.activity = Ready;
    presented.skip_blocked = Some("Wait for other merges".into());
    presented.delete_blocked = Some("Busy".into());
    presented.actions = vec![
        (Delete, true),
        (Move(Stage::CodeReview), false),
        (Move(Stage::Merge), true),
        (ShowProcesses, false),
    ];
    assert_eq!(presented.step(), Some(&Move(Stage::CodeReview)));
    assert_eq!(
        menu_entries(&presented),
        MenuEntries {
            others: vec![
                (
                    Move(Stage::Merge),
                    true,
                    Some("Wait for other merges".into())
                ),
                (ShowProcesses, false, None),
            ],
            delete: Some((Delete, true, Some("Busy".into()))),
        }
    );

    assert_eq!(delete_item_label(&Delete), "Delete");
    assert_eq!(delete_item_label(&RetryDeletion), "Retry deletion…");

    // A retried deletion is the band's, and "Remove anyway" stays here.
    presented.actions = vec![(RetryDeletion, false), (RemoveWithoutTeardown, false)];
    assert_eq!(
        menu_entries(&presented),
        MenuEntries {
            others: vec![(RemoveWithoutTeardown, false, None)],
            delete: None,
        }
    );

    // Deleting elsewhere blocks answering, and the menu says so.
    presented.activity.activity = Waiting;
    presented.actions = vec![(Delete, false), (Answer, true)];
    assert_eq!(presented.step(), None);
    assert_eq!(
        menu_entries(&presented).others,
        vec![(
            Answer,
            true,
            Some("Wait for the ticket deletion to finish".into())
        )]
    );
}

#[::core::prelude::v1::test]
fn the_menu_moves_a_card_only_where_it_is_not() {
    let mut presented = (*card("ticket", Stage::Todo)).clone();
    let at = |first, last| Edges { first, last };
    let entries = |card: &CardPresentation, edges| {
        let ReorderEntries {
            top,
            bottom,
            blocked,
        } = reorder_entries(card, edges);
        (top, bottom, blocked)
    };
    assert_eq!(entries(&presented, at(false, false)), (true, true, None));
    assert_eq!(entries(&presented, at(true, false)), (false, true, None));
    assert_eq!(entries(&presented, at(false, true)), (true, false, None));
    // Alone in its column, it has nowhere to go.
    assert_eq!(entries(&presented, at(true, true)), (false, false, None));

    // A blocked move stays, disabled, and says why.
    presented.reorder_blocked = Some("Wait for the ticket operation to finish".into());
    assert_eq!(
        entries(&presented, at(true, false)),
        (
            false,
            true,
            Some("Wait for the ticket operation to finish".into())
        )
    );

    // Another computer's ticket keeps its place without offering moves.
    presented.remote = true;
    presented.reorder_blocked = Some(REMOTE_TICKET.into());
    let ReorderEntries { top, bottom, .. } = reorder_entries(&presented, at(false, false));
    assert!(!top && !bottom);
}

#[::core::prelude::v1::test]
fn a_move_names_only_where_it_goes_on_the_band() {
    let action = CardAction::Move(Stage::CodeReview);
    assert_eq!(action.step_label(), "Code Review →");
    assert_eq!(action.label(), "Move to Code Review");
    assert_eq!(CardAction::RetryMerge.step_label(), "Retry merge");
}

fn model(stage: Stage) -> (BoardModel, DragTicket) {
    let card = card("ticket", stage);
    let mut model = BoardModel {
        project: "project".into(),
        name: "Test".into(),
        icon: None,
        path: "/repo".into(),
        remote: "origin".into(),
        target_branch: None,
        pull_requests: false,
        branch: "main".into(),
        local: false,
        settings_blocked: None,
        error: None,
        sync: Default::default(),
        columns: Default::default(),
        canvas_open: false,
        autopilot: None,
    };
    model.columns[stage.index()].push(card.clone());
    (
        model,
        DragTicket {
            project: "project".into(),
            card,
        },
    )
}

#[::core::prelude::v1::test]
fn drops_only_reorder_or_follow_the_workflow() {
    for source in Stage::ALL {
        let (model, drag) = model(source);
        for destination in Stage::ALL {
            assert_eq!(
                model.drop_blocked(&drag, destination).is_none(),
                source == destination || source.can_move_to(destination)
            );
        }
    }
}

#[::core::prelude::v1::test]
fn in_progress_may_skip_code_review_unless_blocked() {
    let (mut model, drag) = model(Stage::InProgress);
    assert!(model.drop_blocked(&drag, Stage::CodeReview).is_none());
    assert!(model.drop_blocked(&drag, Stage::Merge).is_none());
    let card = Arc::make_mut(&mut model.columns[Stage::InProgress.index()][0]);
    card.move_blocked = Some("Choose a code review agent".into());
    assert!(model.drop_blocked(&drag, Stage::CodeReview).is_some());
    assert!(model.drop_blocked(&drag, Stage::Merge).is_none());
    let card = Arc::make_mut(&mut model.columns[Stage::InProgress.index()][0]);
    card.skip_blocked = Some("Wait for other merges".into());
    assert!(model.drop_blocked(&drag, Stage::Merge).is_some());
    let (model, drag) = self::model(Stage::CodeReview);
    assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
    assert!(model.drop_blocked(&drag, Stage::Merge).is_none());
}

#[::core::prelude::v1::test]
fn stale_locked_cross_project_and_unready_drops_are_rejected() {
    let (mut model, mut drag) = model(Stage::Planning);
    let live = &mut model.columns[Stage::Planning.index()][0];
    Arc::make_mut(live).move_blocked = Some("Answer pending questions".into());
    assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
    assert!(model.drop_blocked(&drag, Stage::Planning).is_none());
    Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]).working = true;
    assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
    Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]).working = false;
    model.error = Some("Locked".into());
    assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
    model.error = None;
    drag.project = "another-project".into();
    assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
    drag.project = model.project.clone();
    Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]).stage = Stage::InProgress;
    assert!(model.drop_blocked(&drag, Stage::InProgress).is_some());
    model.columns[Stage::Planning.index()].clear();
    assert!(model.drop_blocked(&drag, Stage::Planning).is_some());
}

#[::core::prelude::v1::test]
fn tickets_run_elsewhere_stay_put() {
    let (mut model, drag) = model(Stage::Planning);
    let card = Arc::make_mut(&mut model.columns[Stage::Planning.index()][0]);
    card.remote = true;
    card.move_blocked = Some("Started on another computer".into());
    for stage in [Stage::Planning, Stage::InProgress] {
        assert_eq!(
            model.drop_blocked(&drag, stage).as_deref(),
            Some("Started on another computer")
        );
    }
}

// A separate module: the glob import above shadows `#[test]`.
mod arrivals {
    use super::super::Board;
    use super::{card, model, test_header};
    use crate::kanban::Stage;
    use gpui_kit::{AppContext as _, WeakEntity};
    use std::time::Duration;

    /// A card fades in where it lands, but not the board's first cards.
    #[gpui_kit::test]
    fn cards_arrive_in_the_column_they_move_to(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (model, _) = model(Stage::Todo);
        let board = cx.new(|cx| {
            let meter = test_header(cx);
            Board::new(model.clone(), WeakEntity::new_invalid(), meter, cx)
        });
        board.read_with(cx, |board, _| assert!(board.arrived.is_empty()));

        let mut moved = model.clone();
        moved.columns[Stage::Todo.index()].clear();
        moved.columns[Stage::Planning.index()] = vec![card("ticket", Stage::Planning)];
        board.update(cx, |board, cx| board.set_model(moved.clone(), cx));
        board.read_with(cx, |board, _| {
            assert_eq!(board.arrived.keys().collect::<Vec<_>>(), ["ticket"]);
        });

        cx.executor().advance_clock(Duration::from_millis(500));
        let mut added = moved;
        added.columns[Stage::Todo.index()] = vec![card("other", Stage::Todo)];
        board.update(cx, |board, cx| board.set_model(added, cx));
        board.read_with(cx, |board, _| {
            assert_eq!(
                board.arrived.keys().collect::<Vec<_>>(),
                ["other"],
                "a settled card is let go"
            );
        });
    }
}

// A separate module: the glob import above shadows `#[test]`.
mod scrolling {
    use super::super::{Board, TicketActivity};
    use super::{card, model, test_header};
    use crate::kanban::Stage;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, ScrollDelta, WeakEntity, point, px, size};
    use std::{cell::Cell, rc::Rc, sync::Arc};

    /// Shows the board as the workspace does, or another view in its place.
    struct Shell {
        board: gpui_kit::Entity<Board>,
        shown: bool,
    }

    impl gpui_kit::Render for Shell {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            use gpui_kit::{ParentElement as _, Styled as _, prelude::FluentBuilder as _};
            gpui_kit::div()
                .size_full()
                .when(self.shown, |d| d.child(Board::element(&self.board, cx)))
        }
    }

    /// The board is cached, and its spinners turn in a view over it: only
    /// visible ones, only while it's drawn, and without redrawing it.
    #[gpui_kit::test]
    fn spinners_turn_over_the_board_without_redrawing_it(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let with_card = |stage: Stage, activity| {
            let (mut model, _) = model(Stage::InProgress);
            let mut card = (*card("ticket", stage)).clone();
            card.activity.activity = activity;
            model.columns[Stage::InProgress.index()].clear();
            model.columns[stage.index()] = vec![Arc::new(card)];
            model
        };
        let working = with_card(Stage::InProgress, TicketActivity::Working);
        let mut shell = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let board =
                cx.new(|cx| Board::new(working, WeakEntity::new_invalid(), test_header(cx), cx));
            let view = cx.new(|_| Shell { board, shown: true });
            shell = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let shell = shell.unwrap();
        let board = cx.update(|_, cx| shell.read(cx).board.clone());
        let spinners = cx.update(|_, cx| board.read(cx).spinners.clone());
        cx.simulate_resize(size(px(1900.), px(500.)));
        cx.update(|window, cx| window.render_frame(cx));
        let recorded = cx.update(|_, cx| board.read(cx).spinner_slots.clone());
        let slots = || recorded.0.borrow().clone();
        let slot = slots();
        assert_eq!(slot.len(), 1);
        let column =
            cx.update(|_, cx| board.read(cx).column_bounds[Stage::InProgress.index()].get());
        assert!(
            column.contains(&slot[0].bounds.center()),
            "{slot:?} in {column:?}"
        );
        let armed = |cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| spinners.read(cx).ticker.armed())
        };
        assert!(armed(cx));

        let redraws = Rc::new(Cell::new(0));
        let _observe = cx.update(|_, cx| {
            let redraws = redraws.clone();
            cx.observe(&spinners, move |_, _| redraws.set(redraws.get() + 1))
        });
        let renders = cx.update(|_, cx| board.read(cx).renders);
        let step = |cx: &mut gpui_kit::VisualTestContext, steps| {
            for _ in 0..steps {
                cx.executor().advance_clock(crate::design::SPINNER_STEP);
                cx.run_until_parked();
                // A frame as the app draws one: `render_frame` refreshes,
                // which would redraw the cached board too.
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
        };
        step(cx, 3);
        assert!(redraws.get() >= 3, "they turn: {}", redraws.get());
        assert_eq!(
            cx.update(|_, cx| board.read(cx).renders),
            renders,
            "the board stays"
        );

        // Hidden behind another view, they stop until it's back.
        let show = |cx: &mut gpui_kit::VisualTestContext, shown| {
            cx.update(|_, cx| {
                shell.update(cx, |shell, cx| {
                    shell.shown = shown;
                    cx.notify();
                })
            });
            cx.update(|window, cx| window.render_frame(cx));
        };
        show(cx, false);
        step(cx, 2);
        assert!(!armed(cx));
        let before = redraws.get();
        step(cx, 3);
        assert_eq!(redraws.get(), before, "nothing turns while hidden");
        show(cx, true);
        assert!(armed(cx));

        // Scrolled out of sight, a working card doesn't keep them turning.
        cx.simulate_resize(size(px(700.), px(500.)));
        let done = with_card(Stage::Done, TicketActivity::Working);
        cx.update(|_, cx| board.update(cx, |board, cx| board.set_model(done, cx)));
        cx.update(|window, cx| window.render_frame(cx));
        step(cx, 2);
        assert!(slots().is_empty());
        assert!(!armed(cx));

        // Nor once it's idle.
        cx.simulate_resize(size(px(1900.), px(500.)));
        let idle = with_card(Stage::InProgress, TicketActivity::Idle);
        cx.update(|_, cx| board.update(cx, |board, cx| board.set_model(idle, cx)));
        cx.update(|window, cx| window.render_frame(cx));
        step(cx, 2);
        assert!(slots().is_empty());
        assert!(!armed(cx));
    }

    /// The regression: the columns row was stretched to the viewport, so the
    /// board never measured overflow and couldn't scroll sideways.
    #[gpui_kit::test]
    fn narrow_board_scrolls_sideways_and_long_columns_scroll_down(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (mut model, _) = model(Stage::Todo);
        model.columns[Stage::Todo.index()] = (0..30)
            .map(|ix| card(&format!("ticket-{ix}"), Stage::Todo))
            .collect();
        let mut board = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view =
                cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
            board = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let board = board.unwrap();
        cx.simulate_resize(size(px(700.), px(500.)));
        cx.update(|window, cx| window.render_frame(cx));
        cx.update(|window, cx| {
            assert!(board.read(cx).scroll.max_offset().x > px(0.));
            assert!(
                board.read(cx).lists[Stage::Todo.index()]
                    .max_offset_for_scrollbar()
                    .y
                    > px(0.)
            );
            // A vertical wheel scrolls only the column under the pointer.
            let before = board.read(cx).test_scroll_position();
            window.scroll(
                "column-To Do",
                ScrollDelta::Pixels(point(px(0.), px(-200.))),
                cx,
            );
            window.render_frame(cx);
            let after = board.read(cx).test_scroll_position();
            assert!(
                after.1[Stage::Todo.index()] > before.1[Stage::Todo.index()],
                "{before:?} -> {after:?}"
            );
            assert_eq!(after.0.x, px(0.));
        });
        let bar = cx.debug_bounds("board-scrollbar").unwrap();
        assert_eq!(bar, cx.update(|_, cx| board.read(cx).scroll.bounds()));
        cx.update(|window, cx| {
            // A horizontal wheel scrolls the board.
            window.scroll(
                "column-Backlog",
                ScrollDelta::Pixels(point(px(-200.), px(0.))),
                cx,
            );
            window.render_frame(cx);
            assert!(board.read(cx).test_scroll_position().0.x < px(0.));
        });
        // The regression: the bar was a child of the scrolled row, so it slid
        // away with the columns.
        assert_eq!(cx.debug_bounds("board-scrollbar").unwrap(), bar);
        // Wide enough for all seven columns.
        cx.simulate_resize(size(px(2100.), px(500.)));
        cx.update(|window, cx| {
            window.render_frame(cx);
            assert_eq!(board.read(cx).scroll.max_offset().x, px(0.));
        });
    }

    /// The regression: the column scrollbar overlaid the list, so its thumb
    /// sat on the cards' right edge. It now hangs in the column gap.
    #[gpui_kit::test]
    fn column_scrollbar_sits_in_the_gap_beside_the_cards(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (mut model, _) = model(Stage::Todo);
        model.columns[Stage::Todo.index()] = (0..30)
            .map(|ix| card(&format!("ticket-{ix}"), Stage::Todo))
            .collect();
        let mut board = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view =
                cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
            board = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let board = board.unwrap();
        cx.simulate_resize(size(px(1900.), px(500.)));
        cx.update(|window, cx| window.render_frame(cx));
        let bar = cx.debug_bounds("column-scrollbar-To Do").unwrap();
        let (column, next) = cx.update(|_, cx| {
            let board = board.read(cx);
            (
                board.column_bounds[Stage::Todo.index()].get(),
                board.column_bounds[Stage::Planning.index()].get(),
            )
        });
        // The thumb sits 4px in from the bar's end, 6-8px wide: past the
        // cards and short of the next column.
        assert!(
            bar.right() - px(12.) >= column.right(),
            "{bar:?} vs {column:?}"
        );
        assert!(bar.right() - px(4.) <= next.left(), "{bar:?} vs {next:?}");
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/resource-meter-ui-test"]
fn resource_meter_ui_preview() {
    use super::super::resource_meter::{AgentRow, Reading};

    use gpui_kit::component::ThemeMode;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, HeadlessAppContext, WeakEntity, px, size};

    const MB: u64 = 1 << 20;
    let output = preview_output("resource-meter-ui-test");
    let row =
        |id: &str, title: &str, detail: &str, working, cpu, memory, shares: (f32, f32)| AgentRow {
            id: id.into(),
            title: title.to_string().into(),
            detail: detail.to_string().into(),
            working,
            cpu: Some(cpu),
            memory,
            cpu_share: shares.0,
            memory_share: shares.1,
        };
    let reading = Reading {
        working: 3,
        agents_cpu: Some(15.5),
        machine_cpu: Some(38.),
        agents_memory: 3 * 1024 * MB,
        memory_used: 18 * 1024 * MB,
        memory_total: 32 * 1024 * MB,
        rows: vec![
            row(
                "a",
                "Kanban resource meter",
                "Working · girard · Claude Code",
                true,
                9.4,
                1270 * MB,
                (1., 1.),
            ),
            row(
                "b",
                "Fix PR sync retries",
                "Working · girard · Codex",
                true,
                4.1,
                820 * MB,
                (0.44, 0.64),
            ),
            row(
                "c",
                "Migrate auth to OAuth",
                "Working · infra · Copilot CLI · container",
                true,
                2.,
                610 * MB,
                (0.22, 0.48),
            ),
            row(
                "d",
                "Release notes v0.1.13",
                "Idle · girard · Claude Code",
                false,
                0.,
                340 * MB,
                (0., 0.26),
            ),
        ],
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (model, _) = model(Stage::Todo);
        let reading = reading.clone();
        let handle = cx
            .open_window(size(px(1100.), px(460.)), |window, cx| {
                let header = MainHeader::fixed(reading, cx);
                let view = cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), header, cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 4, std::time::Duration::from_millis(200));
        };
        settle(&mut cx);
        cx.save_shot(handle, output.join(format!("header-{appearance}.png")));
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("board-resources", cx)
        })
        .unwrap();
        settle(&mut cx);
        cx.save_shot(handle, output.join(format!("popover-{appearance}.png")));
    }
}

#[::core::prelude::v1::test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/repository-settings-ui-test"]
fn repository_settings_ui_preview() {
    use gpui_kit::component::ThemeMode;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, HeadlessAppContext, WeakEntity, px, size};

    let output = preview_output("repository-settings-ui-test");
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| crate::git::git(repo.path(), args).unwrap();
    git(&["init", "-q"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "start",
    ]);
    git(&["remote", "add", "origin", "https://example.com/girard.git"]);
    git(&[
        "remote",
        "add",
        "upstream",
        "https://example.com/upstream.git",
    ]);
    for branch in ["main", "release/2.0", "next"] {
        git(&[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            "HEAD",
        ]);
    }
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (mut model, _) = model(Stage::Todo);
        model.path = repo.path().to_path_buf();
        model.pull_requests = true;
        let handle = cx
            .open_window(size(px(900.), px(420.)), |window, cx| {
                let view =
                    cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 4, std::time::Duration::from_millis(200));
        };
        settle(&mut cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("board-settings", cx)
        })
        .unwrap();
        settle(&mut cx);
        cx.save_shot(handle, output.join(format!("settings-{appearance}.png")));
        // The branches come from the remote's refs.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("settings-target", cx)
        })
        .unwrap();
        settle(&mut cx);
        cx.save_shot(
            handle,
            output.join(format!("settings-branches-{appearance}.png")),
        );

        // Without a remote: None, local branches and no pull requests.
        let (mut local, _) = self::model(Stage::Todo);
        local.path = repo.path().to_path_buf();
        local.remote = String::new();
        local.local = true;
        local.pull_requests = true;
        let handle = cx
            .open_window(size(px(900.), px(420.)), |window, cx| {
                let view =
                    cx.new(|cx| Board::new(local, WeakEntity::new_invalid(), test_header(cx), cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 4, std::time::Duration::from_millis(200));
        };
        settle(&mut cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("board-settings", cx)
        })
        .unwrap();
        settle(&mut cx);
        cx.save_shot(
            handle,
            output.join(format!("settings-local-{appearance}.png")),
        );
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("settings-remote", cx)
        })
        .unwrap();
        settle(&mut cx);
        cx.save_shot(
            handle,
            output.join(format!("settings-local-remotes-{appearance}.png")),
        );

        // The sync popover, in the same rows.
        let (mut synced, _) = self::model(Stage::Todo);
        synced.sync.on = true;
        synced.sync.status = "Synced 2 min ago".into();
        let handle = cx
            .open_window(size(px(900.), px(420.)), |window, cx| {
                let view =
                    cx.new(|cx| Board::new(synced, WeakEntity::new_invalid(), test_header(cx), cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        for _ in 0..2 {
            cx.run_until_parked();
            cx.redraw(handle);
        }
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("board-sync", cx)
        })
        .unwrap();
        cx.frames(handle, 4, std::time::Duration::from_millis(200));
        cx.save_shot(handle, output.join(format!("sync-{appearance}.png")));
    }
}

mod header {
    use super::super::Board;
    use super::{model, test_header};
    use crate::kanban::Stage;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, WeakEntity, px, size};

    /// The cloud's shape and color tell the sync's state, so no dot is
    /// drawn over it.
    #[gpui_kit::test]
    fn sync_mark_tells_the_state(cx: &mut gpui_kit::TestAppContext) {
        use super::super::{SyncPresentation, sync_mark};
        use gpui_kit::assets::IconName as Lucide;
        use gpui_kit::component::ActiveTheme as _;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
            let theme = cx.theme();
            let sync = |on, running, failed| SyncPresentation {
                on,
                running,
                failed,
                ..Default::default()
            };
            for (state, icon, color) in [
                (
                    sync(false, false, false),
                    Lucide::CloudOff,
                    theme.muted_foreground,
                ),
                (
                    sync(false, false, true),
                    Lucide::CloudOff,
                    theme.muted_foreground,
                ),
                (
                    sync(true, true, false),
                    Lucide::CloudSync,
                    theme.muted_foreground,
                ),
                (sync(true, false, true), Lucide::CloudAlert, theme.danger),
                (sync(true, false, false), Lucide::CloudCheck, theme.success),
            ] {
                let (shown, tint, _) = sync_mark(&state, theme);
                assert_eq!((shown, tint), (icon, color));
            }
        });
    }

    /// The header's controls sit on the middle line of the band, the
    /// tools on the toolbar's.
    #[gpui_kit::test]
    fn header_controls_are_centered_in_the_band(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::design::init(cx);
        });
        let (mut model, _) = model(Stage::Todo);
        model.sync.on = true;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view =
                cx.new(|cx| Board::new(model, WeakEntity::new_invalid(), test_header(cx), cx));
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.simulate_resize(size(px(1200.), px(500.)));
        cx.update(|window, cx| {
            window.render_frame(cx);
            let band = crate::design::HEADER_HEIGHT / 2.;
            let tools = crate::design::HEADER_HEIGHT + crate::design::TOOLBAR_HEIGHT / 2.;
            for (id, middle) in [
                ("board-resources", px(band)),
                ("canvas-toggle", px(band)),
                ("board-settings", px(tools)),
                ("board-worktree-setup", px(tools)),
                ("board-sync", px(tools)),
                ("board-folder", px(tools)),
            ] {
                let bounds = window.find(id).bounds();
                assert_eq!(
                    bounds.size.height,
                    px(crate::design::COMPACT_CONTROL),
                    "{id}"
                );
                assert!(
                    (bounds.center().y - middle).abs() <= px(0.5),
                    "{id} at {bounds:?}"
                );
            }
        });
    }
}
