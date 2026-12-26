//! Rendering of transcript rows.

pub(crate) use crate::design::icon_tile;
use crate::design::px;
use gpui_kit::base::{SelectableText, TextView, TextViewState};
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::clipboard::Clipboard;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, button::ButtonVariants as _,
    h_flex, message_scroller::MessageScroller, spinner::Spinner, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use crate::edit_diff::display_path;
use crate::{
    design::{self, KeyOn},
    harnesses,
    image_viewer::ImageKey,
    markdown::{conversation_markdown, markdown_view, plain_text_markdown},
    mcp_card::McpCard,
    question_card::QuestionCard,
    session::{
        Activity, PermissionChoice, Session, TextPart, TurnIndicator, part_text, tool_file,
        tool_parts, tool_summary,
    },
    store::{
        ChatItem, ChatPresentation, Decision, NoticeAction, NoticeKind, SavedAttachment, SavedImage,
    },
    text::{clip, format_elapsed, human_tokens, one_line},
};

/// A bounded viewport allows GPUI to cache the transcript's layout and paint.
pub fn transcript(session: &Entity<Session>) -> Div {
    div().flex_1().min_h_0().child(
        session
            .clone()
            .cached(StyleRefinement::default().size_full()),
    )
}

// Keep transcript rendering behind the session's entity boundary. Ordinary
// composer redraws can then reuse it; Session::changed invalidates it when the
// conversation changes.
impl Render for Session {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::SessionRender);
        #[cfg(test)]
        if tests::TRACKED.get() == Some(cx.entity_id()) {
            tests::RENDERS.with(|count| count.set(count.get() + 1));
        }
        // Read back if it was let go; large ones show this meanwhile.
        self.request_transcript(cx);
        if !self.transcript_loaded() {
            return loading_skeleton(cx);
        }
        if self.record.items.is_failed() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(cx.theme().danger)
                .child("This conversation couldn't be read. Its file is left as it was.")
                .into_any_element();
        }
        if self.record.items.is_empty() {
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .px_4()
                .text_center()
                .child(crate::assets::app_logo(px(52.)).opacity(0.6))
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "Describe a task and {} will work on it in this folder.",
                    self.record.setup.harness.label()
                ))
                .child(
                    div()
                        .text_xs()
                        .child("Type / for commands, or drop files to attach them."),
                )
                .into_any_element();
        }

        self.trim_text_views();
        // Rows report themselves as the list lays them out.
        self.laid_out.clear();
        let session = cx.entity();
        let ticks = self.render_ticks(cx);
        let scroller = MessageScroller::new(
            SharedString::from(format!("scroller-{}", self.record.id)),
            self.scroller.clone(),
            move |ix, window, cx| {
                let gap = gap_before(&session, ix, cx);
                div().w_full().flex().justify_center().px_4().pt(gap).child(
                    div()
                        .w_full()
                        .max_w(px(design::CONTENT_WIDTH))
                        .child(render_item(&session, ix, window, cx)),
                )
            },
        )
        .with_row_style(StyleRefinement::default().pb_0())
        .with_jump_button_style(jump_button_style(cx))
        .with_jump_button_renderer(design::control_size)
        .with_jump_button_transition(JUMP_TRANSITION)
        // Room above the first row for the search box floating over it.
        .when(self.is_searching(), |scroller| {
            scroller.with_list_style(StyleRefinement::default().pt(px(SEARCH_CLEARANCE)))
        })
        .size_full();
        div()
            .relative()
            .size_full()
            .child(scroller)
            .children(ticks)
            .into_any_element()
    }
}

pub(crate) const MAX_BLOCK_CHARS: usize = 6000;

/// How long the jump-to-latest button takes to fade in or out.
pub(crate) const JUMP_TRANSITION: std::time::Duration = std::time::Duration::from_millis(200);

/// The jump-to-latest button floats over the text. The kit builds it as a
/// secondary button but then fills it with the transcript's own background,
/// so it vanished; this puts the secondary fill back and lifts it off the
/// text with a border and a shadow.
pub(crate) fn jump_button_style(cx: &App) -> StyleRefinement {
    let theme = cx.theme();
    StyleRefinement::default()
        .bg(theme.secondary)
        .text_color(theme.foreground)
        .border_color(theme.input)
        .shadow_md()
}

/// Height the transcript's search box takes from the top of the transcript.
const SEARCH_CLEARANCE: f32 = 52.;

/// Largest size a tool's image is shown at; click it for the full picture.
const THUMBNAIL: Size<f32> = Size {
    width: 616.,
    height: 352.,
};

/// A tool's image at most [`THUMBNAIL`] big, opening in the image viewer.
fn thumbnail(
    session: &Entity<Session>,
    (row, n): (usize, usize),
    image: &SavedImage,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let (w, h) = (image.width.max(1) as f32, image.height.max(1) as f32);
    let scale = (THUMBNAIL.width / w).min(THUMBNAIL.height / h).min(1.);
    let id = SharedString::from(format!(
        "tool-image-{}-{row}-{n}",
        session.read(cx).record.id
    ));
    let session = session.clone();
    let tile = div().id(id);
    #[cfg(test)]
    let tile = tile.test_support();
    tile.flex_shrink_0()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .overflow_hidden()
        .cursor_pointer()
        .hover(|s| s.border_color(theme.ring))
        .child(img(image.path.clone()).w(px(w * scale)).h(px(h * scale)))
        .on_click(move |_, window, cx| {
            open_image(&session, ImageKey::Item { row, n }, window, cx);
        })
}

/// A card for an attached picture or file that opens it when clicked. A
/// `tile` shows a picture as a square preview without its name.
pub fn attachment_card(
    id: ElementId,
    attachment: &SavedAttachment,
    tile: bool,
) -> gpui_kit::component::attachment::Attachment {
    let description = match attachment {
        SavedAttachment::Image(image) => format!("{} × {}", image.width, image.height),
        SavedAttachment::File { path } => path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    };
    attachment_card_named(id, attachment, attachment.name(), description, tile)
}

/// [`attachment_card`] titled `name` over `description`.
pub fn attachment_card_named(
    id: ElementId,
    attachment: &SavedAttachment,
    name: String,
    description: String,
    tile: bool,
) -> gpui_kit::component::attachment::Attachment {
    use gpui_kit::component::attachment::{
        Attachment, AttachmentContent, AttachmentDescription, AttachmentMedia, AttachmentTitle,
    };
    let path = attachment.path().to_path_buf();
    let card = Attachment::new()
        .id(id)
        .small()
        .tooltip(path.display().to_string())
        .on_click({
            let path = path.clone();
            move |_, _, _| crate::launch::open_url(&path)
        });
    let content = AttachmentContent::new()
        .title(AttachmentTitle::new(name))
        .description(AttachmentDescription::new(description));
    match attachment {
        SavedAttachment::Image(image) if tile => card
            .axis(Axis::Vertical)
            .media(AttachmentMedia::new().src(image.path.clone())),
        SavedAttachment::Image(image) => card
            .media(AttachmentMedia::new().src(image.path.clone()))
            .content(content),
        SavedAttachment::File { path } => {
            let icon = if path.is_dir() {
                gpui_kit::assets::IconName::Folder
            } else {
                gpui_kit::assets::IconName::File
            };
            card.media(AttachmentMedia::new().child(Icon::new(icon)))
                .content(content)
        }
    }
}

/// What [`render_item`] needs of `item`: long text that its row draws
/// through a text view (from the session) or not at all is left out.
fn row_copy(item: &ChatItem) -> ChatItem {
    match item {
        ChatItem::Assistant {
            presentation: None, ..
        } => ChatItem::Assistant {
            text: String::new(),
            presentation: None,
        },
        ChatItem::Thinking { text } => ChatItem::Thinking {
            text: one_line(text, 90),
        },
        item => item.clone(),
    }
}

fn decision_label(d: Decision) -> &'static str {
    match d {
        Decision::Pending => "",
        Decision::Allowed => "Allowed",
        Decision::AllowedAlways => "Always allowed",
        Decision::Denied => "Denied",
        Decision::Cancelled => "Cancelled",
    }
}

/// Selectable monospaced text in a muted box.
pub(crate) fn mono_block(id: impl Into<ElementId>, text: String, cx: &App) -> Div {
    mono_frame(cx).child(SelectableText::new(id, text))
}

/// The muted, monospaced box of [`mono_block`], to fill.
pub(crate) fn mono_frame(cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .w_full()
        .px_2()
        .py_1p5()
        .rounded(theme.radius)
        .bg(theme.muted)
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.foreground)
}

/// The session's text view of `part` of row `ix`, which search highlights.
pub(crate) fn part_view(
    session: &Entity<Session>,
    ix: usize,
    part: TextPart,
    cx: &mut App,
) -> Option<Entity<TextViewState>> {
    session.update(cx, |s, cx| {
        let markdown = s.part_markdown(ix, part)?;
        Some(s.text_view((ix, part), &markdown, cx))
    })
}

/// Space above transcript row `ix`: tight between consecutive tool calls and
/// thinking, roomier around prose and cards, most before the user's messages.
pub fn gap_before(session: &Entity<Session>, ix: usize, cx: &App) -> Pixels {
    let s = session.read(cx);
    let items = &s.record.items;
    let compact = |item: Option<&ChatItem>| {
        matches!(
            item,
            Some(ChatItem::Tool { .. } | ChatItem::Thinking { .. })
        )
    };
    match items.get(ix) {
        _ if ix == 0 => px(0.),
        Some(ChatItem::User {
            presentation:
                None
                | Some(
                    ChatPresentation::SessionMessage { .. }
                    | ChatPresentation::WakeupCall
                    | ChatPresentation::AutomationRun { .. }
                    | ChatPresentation::RemoteDevice { .. },
                ),
            ..
        }) => crate::design::layout_px(32.),
        // A reply that only proposed the plan a plan card shows draws nothing.
        Some(ChatItem::Assistant { text, .. })
            if s.plan_shown_in_card(ix)
                && crate::plan_text::parse(text, false)
                    .without_plan
                    .trim()
                    .is_empty()
                && s.record.approved_plan_item != Some(ix)
                && s.plan_approval_item() != Some(ix) =>
        {
            px(0.)
        }
        item if compact(item) && compact(items.get(ix - 1)) => px(4.4),
        _ => px(17.6),
    }
}

pub fn render_item(
    session: &Entity<Session>,
    ix: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    use crate::motion::{self, Grow};
    let s = session.read(cx);
    // The working indicator isn't an item: its index passes to the next one,
    // so it keeps its own arrival and its own element state.
    let indicator = ix == s.record.items.len();
    let (fresh, id) = if indicator {
        (s.indicator_fresh, ElementId::from("working-grow"))
    } else {
        (s.fresh.get(&ix).copied(), ("transcript-grow", ix).into())
    };
    // One id for arriving and gliding, so a reply's measurements carry from
    // its arrival into its glide.
    let glides = s.glides(ix, cx);
    let row = render_row(session, ix, window, cx);
    match fresh {
        Some(fresh) if fresh.opens => {
            let t = motion::arrival_over(fresh.born, motion::slow(cx), window, cx);
            if t < 1. {
                let rise = if fresh.sent {
                    motion::SEND_SLIDE
                } else {
                    motion::SLIDE
                };
                let slid = motion::arrive_by(div().w_full(), t, rise).child(row);
                return Grow::new(id, slid).open(t).glide(glides).into_any_element();
            }
        }
        Some(fresh) => {
            let t = motion::arrival(fresh.born, window, cx);
            if t < 1. {
                return motion::arrive(div().w_full(), t)
                    .child(row)
                    .into_any_element();
            }
        }
        None => {}
    }
    if glides {
        Grow::new(id, row).glide(true).into_any_element()
    } else {
        row
    }
}

/// A conversation still being read back: the shape of one, pulsing.
fn loading_skeleton(cx: &App) -> AnyElement {
    use gpui_kit::component::skeleton::Skeleton;
    let theme = cx.theme();
    // Each in a row of its own id, as each pulses by its own state.
    let block = |ix: usize, width: f32, height: f32, radius: Pixels| {
        div()
            .id(("transcript-skeleton", ix))
            .w(relative(width))
            .child(Skeleton::new().h(px(height)).rounded(radius))
    };
    let line = |ix: usize, width: f32| block(ix, width, 12., theme.radius);
    div()
        .size_full()
        .flex()
        .justify_center()
        .px_4()
        .pt(px(36.))
        .child(
            v_flex()
                .w_full()
                .max_w(px(design::CONTENT_WIDTH))
                .gap_2()
                .child(
                    h_flex()
                        .justify_end()
                        .child(block(0, 0.42, 44., theme.radius_lg)),
                )
                .child(div().h(px(18.)))
                .child(line(1, 0.94))
                .child(line(2, 0.86))
                .child(line(3, 0.6))
                .child(div().h(px(10.)))
                .child(block(4, 0.5, 24., theme.radius))
                .child(block(5, 0.38, 24., theme.radius)),
        )
        .into_any_element()
}

/// Row `ix` as it settles.
fn render_row(
    session: &Entity<Session>,
    ix: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    session.update(cx, |s, _| s.laid_out.insert(ix));
    let s = session.read(cx);
    // Rows draw on every frame the transcript does; copy only what they show,
    // not whole tool outputs and messages.
    if let Some(ChatItem::Tool {
        id,
        name,
        input,
        result,
        images,
        is_error,
        nested,
        ..
    }) = s.record.items.get(ix)
    {
        let inspect =
            (crate::subagents::launches(name) && s.subagents.get(id).is_some()).then(|| id.clone());
        let link = (name == artifact::ARTIFACT_TOOL)
            .then(|| artifact::artifact_link(input, result.as_deref(), *is_error))
            .flatten();
        let findings = (name == crate::kanban::review::REPORT_FINDINGS_TOOL)
            .then(|| crate::kanban::review::from_report_findings(input))
            .flatten();
        let (server, label) = tool_parts(name);
        let summary = tool_summary(name, input);
        let file = tool_file(name, input).filter(|file| file.path == summary);
        let summary = match &file {
            Some(file) => display_path(&file.path, &s.record.cwd).to_string(),
            None => summary,
        };
        let row = ToolRow {
            summary: one_line(&summary, 110),
            file,
            server: server.map(str::to_string),
            name: label.to_string(),
            has_result: result.is_some(),
            images: images.clone(),
            is_error: *is_error,
            nested: *nested,
            inspect,
        };
        let nested = *nested;
        let row = tool::render(session, ix, row, window, cx);
        let card = match (link, findings) {
            (Some(link), _) => artifact::render(session, ix, link, nested, cx),
            (None, Some(findings)) => findings::render(session, ix, findings, nested, cx),
            (None, None) => return row,
        };
        return v_flex()
            .w_full()
            .gap_1()
            .child(row)
            .child(card)
            .into_any_element();
    }
    let Some(item) = s.record.items.get(ix).map(row_copy) else {
        return match s.turn_indicator() {
            Some(indicator) if ix == s.record.items.len() => {
                turn_status_row(&s.record.id, &indicator, cx)
            }
            _ => div().into_any_element(),
        };
    };
    let expanded = s.expanded.contains(&ix);
    let sid = s.record.id.clone();

    match item {
        ChatItem::ContainerPrep {
            status,
            sandbox,
            phase,
            output,
            error,
            started_at,
            finished_at,
        } => container_prep::render(
            session,
            ix,
            container_prep::PrepRow {
                status,
                sandbox,
                phase,
                output,
                error,
                started_at,
                finished_at,
            },
            expanded,
            cx,
        ),
        ChatItem::WorktreeSetup {
            status,
            command,
            output,
            exit,
            started_at,
            finished_at,
        } => worktree_setup::render(
            session,
            ix,
            worktree_setup::SetupRow {
                status,
                command,
                output,
                exit,
                started_at,
                finished_at,
            },
            expanded,
            cx,
        ),
        ChatItem::TicketSummary {
            usage,
            started_at,
            finished_at,
        } => ticket_summary::render(&sid, ix, &usage, started_at, finished_at, cx),
        ChatItem::User {
            text,
            presentation: Some(ChatPresentation::MergeInstructions),
            ..
        } => merge_message(session, ix, text, ChatPresentation::MergeInstructions, cx),
        ChatItem::User {
            text,
            presentation: Some(ChatPresentation::ReviewFindings),
            ..
        } => merge_message(session, ix, text, ChatPresentation::ReviewFindings, cx),
        ChatItem::User {
            text,
            presentation: Some(ChatPresentation::ProjectIdea),
            ..
        } => merge_message(session, ix, text, ChatPresentation::ProjectIdea, cx),
        ChatItem::Assistant {
            text,
            presentation: Some(ChatPresentation::MergeReady),
        } => merge_message(session, ix, text, ChatPresentation::MergeReady, cx),
        ChatItem::User {
            text,
            presentation,
            attachments,
            at: _,
        } => message::user(session, ix, text, presentation, attachments, cx),
        ChatItem::Assistant { .. } => message::assistant(session, ix, cx),
        ChatItem::ImplementationRequest { text } => {
            message::implementation_request(session, ix, text, expanded, window, cx)
        }
        ChatItem::Thinking { text } => message::thinking(session, ix, text, expanded, window, cx),

        ChatItem::Tool { .. } => unreachable!("drawn above"),

        ChatItem::Permission {
            tool_name,
            input,
            reason,
            mcp_server,
            decision,
            ..
        } => permission::render(
            session,
            ix,
            permission::PermissionRow {
                tool_name,
                input,
                reason,
                mcp_server,
                decision,
            },
            window,
            cx,
        ),

        ChatItem::Plan {
            input, decision, ..
        } => plan::render(session, ix, input, decision, cx),

        ChatItem::Question { input, .. } => {
            keyed_card(window, format!("question-{sid}-{ix}"), cx, |window, cx| {
                QuestionCard::new(session.clone(), ix, &input, window, cx)
            })
        }

        ChatItem::ReviewFindings { .. } => {
            keyed_card(window, format!("review-{sid}-{ix}"), cx, |window, cx| {
                crate::review_card::ReviewCard::new(session.clone(), ix, window, cx)
            })
        }

        ChatItem::Elicitation { request, .. } => keyed_card(
            window,
            format!("elicitation-{sid}-{ix}"),
            cx,
            |window, cx| {
                crate::elicitation_card::ElicitationCard::new(
                    session.clone(),
                    ix,
                    request,
                    window,
                    cx,
                )
            },
        ),

        ChatItem::McpRequest { request, .. }
            if crate::graph_card::GraphRequestView::is(&request) =>
        {
            keyed_card(window, format!("graph-request-{sid}-{ix}"), cx, |_, _| {
                crate::graph_card::GraphCard::new(session.clone(), ix, &request)
            })
        }

        ChatItem::ComputerAccess {
            request, decision, ..
        } => crate::computer_use::card::render(session, ix, &request, decision, cx),

        ChatItem::McpRequest { request, .. } => keyed_card(
            window,
            format!("mcp-request-{sid}-{ix}"),
            cx,
            |window, cx| McpCard::new(session.clone(), ix, &request, window, cx),
        ),
        ChatItem::Result {
            is_error,
            duration_ms,
            num_turns,
            input_tokens,
            output_tokens,
            at,
            files,
            ..
        } => result::render(
            session,
            ix,
            result::ResultRow {
                is_error,
                duration_ms,
                num_turns,
                input_tokens,
                output_tokens,
                at,
                files,
            },
            cx,
        ),

        ChatItem::Notice { kind, text, action } => {
            notice::render(session, ix, kind, text, action, cx)
        }
    }
}

/// The card entity kept for row `ix` under `key`, made by `build` the first
/// time.
fn keyed_card<V: Render>(
    window: &mut Window,
    key: String,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> AnyElement {
    window
        .use_keyed_state(SharedString::from(key), cx, build)
        .into_any_element()
}

/// Folds or unfolds row `ix`.
pub(super) fn toggle(
    session: &Entity<Session>,
    ix: usize,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let session = session.clone();
    move |_, _, cx| session.update(cx, |s, cx| s.toggle_expanded(ix, cx))
}

/// Ticket approval is routed through the workspace so board and chat share gates.
fn ticket_plan_action(session: &Entity<Session>, ix: usize, cx: &App) -> Option<AnyElement> {
    let s = session.read(cx);
    if s.record.approved_plan_item == Some(ix) {
        return Some(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child("Plan approved")
                .into_any_element(),
        );
    }
    if s.plan_approval_item() != Some(ix) {
        return None;
    }
    let ready = s.plan_ready();
    let session = session.clone();
    Some(
        crate::design::button(("approve-ticket-plan", ix))
            .primary()
            .small()
            .label("Approve plan")
            .disabled(!ready)
            .tooltip(if ready {
                "Move ticket to In Progress and start implementation"
            } else {
                "Finish planning and answer all pending questions before approving"
            })
            .on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.request_plan_approval(ix, cx));
            })
            .into_any_element(),
    )
}

/// A flat card: hairline border, in the accent while it waits for the user.
pub(crate) fn card(theme: &gpui_kit::component::Theme, pending: bool, cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_2()
        .p_3()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(if pending {
            design::brand(cx).accent.opacity(0.55)
        } else {
            theme.border
        })
        .bg(theme.background)
        .text_color(theme.foreground)
}

/// Who answered card `ix` from another device, if one did.
pub(crate) fn remote_mark(s: &Session, ix: usize) -> Option<crate::store::RemoteMark> {
    let id = s.record.items.get(ix)?.request_id()?;
    s.record.remote_marks.get(id).cloned()
}

/// A decided card's outcome: "Allowed", or "Allowed from Jan’s iPhone ·
/// 14:02" when a paired device answered it.
pub(crate) fn decided(
    theme: &gpui_kit::component::Theme,
    decision: Decision,
    mark: Option<crate::store::RemoteMark>,
) -> AnyElement {
    let icon = match decision {
        Decision::Pending => None,
        Decision::Allowed | Decision::AllowedAlways => {
            Some(Icon::new(IconName::Check).text_color(theme.success))
        }
        Decision::Denied => Some(Icon::new(IconName::Close).text_color(theme.danger)),
        Decision::Cancelled => Some(Icon::new(IconName::Minus).text_color(theme.muted_foreground)),
    };
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .children(icon.map(|icon| icon.xsmall()))
        .child(marked(
            decision_label(decision),
            mark.filter(|_| decision != Decision::Pending),
        ))
        .into_any_element()
}

/// An outcome, with the device it came from if one answered.
pub(crate) fn marked(outcome: &str, mark: Option<crate::store::RemoteMark>) -> String {
    match mark {
        Some(mark) => format!(
            "{outcome} from {} · {}",
            mark.device,
            mark.at.with_timezone(&chrono::Local).format("%H:%M")
        ),
        None => outcome.to_string(),
    }
}

/// The transcript's last row while the agent works: what it's doing, for how
/// long, and how many tokens it has produced.
fn turn_status_row(sid: &str, indicator: &TurnIndicator, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let brand = design::brand(cx);
    let lead = match indicator.activity {
        Activity::WaitingForYou => crate::design::waiting_ring(cx).into_any_element(),
        // Turned by the session's clock, not an animation that would redraw
        // the transcript every frame.
        _ => crate::design::stepped_spinner(brand.accent).into_any_element(),
    };
    let stat = |text: String| {
        div()
            .flex_shrink_0()
            .font_family(theme.mono_font_family.clone())
            .child(text)
    };
    h_flex()
        .w_full()
        .h(px(24.))
        .gap_2()
        .px_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().w(px(14.)).flex().justify_center().child(lead))
        .child(match indicator.activity {
            Activity::WaitingForYou => div()
                .min_w_0()
                .truncate()
                .text_color(theme.foreground)
                .child(indicator.activity.label())
                .into_any_element(),
            // A highlight sweeps the label while the agent works, stepped
            // with the spinner rather than redrawing the transcript every
            // frame.
            _ => div()
                .min_w_0()
                .truncate()
                .child(crate::design::stepped_shimmer(
                    indicator.activity.label(),
                    theme.muted_foreground,
                    theme.foreground,
                    cx,
                ))
                .into_any_element(),
        })
        .child("·")
        .child(stat(format_elapsed(indicator.elapsed)))
        .when(indicator.tokens > 0, |row| {
            row.child("·").child(
                stat(format!("↓ {} tokens", human_tokens(indicator.tokens)))
                    .id(SharedString::from(format!("turn-tokens-{sid}")))
                    .tooltip(|window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(
                            "Output tokens so far (estimated while streaming)",
                        )
                        .build(window, cx)
                    }),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests;

#[cfg(all(test, target_os = "linux"))]
mod merge_preview;
mod message;
mod notice;
mod permission;
mod result;

pub mod artifact;
pub(crate) mod findings;
mod gallery;
pub use gallery::open_image;
mod container_prep;
pub(crate) mod edit;
pub(crate) mod peek;
mod plan;
mod refuse;
mod setup_card;
mod ticket_summary;
mod ticks;
mod tool;
mod turn_files;
mod worktree_setup;
use tool::ToolRow;

mod merge;
use merge::merge_message;
#[cfg(test)]
use merge::merge_message_body;
