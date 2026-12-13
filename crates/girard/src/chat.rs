//! Rendering of transcript rows.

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
            scroller.with_list_style(StyleRefinement::default().pt(SEARCH_CLEARANCE))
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
const SEARCH_CLEARANCE: Pixels = px(52.);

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
        name,
        input,
        result,
        images,
        is_error,
        nested,
        ..
    }) = s.record.items.get(ix)
    {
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
    let cwd = s.record.cwd.clone();
    let theme = cx.theme().clone();
    let brand = design::brand(cx);

    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
        }
    };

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
        } => {
            let group = SharedString::from(format!("user-{sid}-{ix}"));
            // A message from a paired device says so under it, as the
            // user's own message.
            let device = match &presentation {
                Some(ChatPresentation::RemoteDevice { device }) => Some(device.clone()),
                _ => None,
            };
            let from = match presentation {
                Some(ChatPresentation::SessionMessage { from }) => Some((
                    gpui_kit::assets::IconName::Inbox,
                    format!("Message from {from}"),
                )),
                Some(ChatPresentation::WakeupCall) => Some((
                    gpui_kit::assets::IconName::AlarmClock,
                    "Wake-up call".to_string(),
                )),
                Some(ChatPresentation::AutomationRun { name }) => Some((
                    gpui_kit::assets::IconName::CalendarClock,
                    format!("Scheduled run · {name}"),
                )),
                _ => None,
            };
            let body = if from.is_some() || device.is_some() {
                crate::local_server::message_body(&text)
            } else {
                &text
            };
            let body_view = (!body.trim().is_empty())
                .then(|| part_view(session, ix, TextPart::Body, cx))
                .flatten();
            v_flex()
                .group(group.clone())
                .w_full()
                .items_end()
                .gap_1()
                .when_some(from, |row, (icon, label)| {
                    row.child(
                        h_flex()
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(icon).xsmall())
                            .child(label),
                    )
                })
                .when_some(body_view, |row, view| {
                    row.child(
                        div()
                            .max_w(relative(0.85))
                            .px_3()
                            .py_2()
                            .rounded(theme.radius_lg)
                            .bg(theme.muted)
                            .text_color(theme.foreground)
                            .text_sm()
                            .child(TextView::new(&view).selectable(true)),
                    )
                })
                .when(!attachments.is_empty(), |row| {
                    row.child(
                        h_flex()
                            .max_w(relative(0.85))
                            .flex_wrap()
                            .justify_end()
                            .gap_2()
                            .children(attachments.iter().enumerate().map(|(n, attachment)| {
                                let id =
                                    SharedString::from(format!("user-attachment-{sid}-{ix}-{n}"));
                                let card = attachment_card(id.into(), attachment, true);
                                if matches!(attachment, SavedAttachment::Image(_)) {
                                    let session = session.clone();
                                    card.on_click(move |_, window, cx| {
                                        let key = ImageKey::Item { row: ix, n };
                                        open_image(&session, key, window, cx);
                                    })
                                } else {
                                    card
                                }
                            })),
                    )
                })
                .when_some(device, |row, device| {
                    row.child(
                        h_flex()
                            .id(SharedString::from(format!("user-from-{sid}-{ix}")))
                            .gap_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(gpui_kit::assets::IconName::Smartphone).xsmall())
                            .child(format!("From {device}")),
                    )
                })
                // Shown while the pointer is over the message.
                .child(
                    div()
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .child(
                            Clipboard::new(SharedString::from(format!("user-copy-{sid}-{ix}")))
                                .tooltip("Copy message")
                                .value(text),
                        ),
                )
                .into_any_element()
        }

        ChatItem::Assistant { .. } => {
            let group = SharedString::from(format!("assistant-{sid}-{ix}"));
            // Read when copied: rows draw every frame and `row_copy` leaves
            // the text out.
            let reply = move |session: &Entity<Session>, cx: &App| match session
                .read(cx)
                .record
                .items
                .get(ix)
            {
                Some(ChatItem::Assistant { text, .. }) => text.clone(),
                _ => String::new(),
            };
            // Prepared once for the row: the view and whether it has text.
            let markdown = session.update(cx, |s, _| s.part_markdown(ix, TextPart::Body));
            // A reply that only proposed the plan a plan card shows is empty.
            let has_text = markdown
                .as_ref()
                .is_some_and(|markdown| !markdown.trim().is_empty());
            let body = markdown.map(|markdown| {
                session.update(cx, |s, cx| s.text_view((ix, TextPart::Body), &markdown, cx))
            });
            let action = ticket_plan_action(session, ix, cx);
            if !has_text && action.is_none() {
                return div().into_any_element();
            }
            v_flex()
                .group(group.clone())
                .gap_2()
                .w_full()
                .text_sm()
                .children(
                    body.map(|view| {
                        markdown_view(&view, &cwd, &session.read(cx).markdown_extensions)
                    }),
                )
                .when_some(action, |row, action| row.child(h_flex().child(action)))
                // Shown while the pointer is over the reply, as for the user's messages.
                .when(has_text, |row| {
                    let session = session.clone();
                    row.child(
                        div()
                            .opacity(0.)
                            .group_hover(group, |s| s.opacity(1.))
                            .child(
                                Clipboard::new(SharedString::from(format!(
                                    "assistant-copy-{sid}-{ix}"
                                )))
                                .tooltip("Copy reply")
                                .value_fn(move |_, cx| reply(&session, cx).into()),
                            ),
                    )
                })
                .into_any_element()
        }

        ChatItem::ImplementationRequest { text } => {
            let body = crate::motion::reveal(
                ("implementation-body", ix),
                expanded,
                window,
                cx,
                |_, cx| {
                    // Nothing to show without text, as before it unfolded.
                    let Some(body) = part_view(session, ix, TextPart::Body, cx) else {
                        return Empty.into_any_element();
                    };
                    v_flex()
                        .w_full()
                        .p_3()
                        .gap_2()
                        .rounded(theme.radius)
                        .bg(theme.muted)
                        .text_sm()
                        .child(TextView::new(&body).selectable(true))
                        .child(
                            h_flex().child(
                                Clipboard::new(SharedString::from(format!(
                                    "implementation-copy-{sid}-{ix}"
                                )))
                                .tooltip("Copy message")
                                .value(text),
                            ),
                        )
                        .into_any_element()
                },
            );
            v_flex()
                .w_full()
                .gap_2()
                .child(
                    h_flex().child(
                        crate::design::button(("implementation-request", ix))
                            .ghost()
                            .small()
                            .icon(crate::motion::chevron(
                                ("implementation-request", ix),
                                expanded,
                                window,
                                cx,
                            ))
                            .label("Implementation requested")
                            .on_click(toggle),
                    ),
                )
                .children(body)
                .into_any_element()
        }

        ChatItem::Thinking { text } => {
            let body = crate::motion::reveal(("think-body", ix), expanded, window, cx, |_, cx| {
                let Some(body) = part_view(session, ix, TextPart::Body, cx) else {
                    return Empty.into_any_element();
                };
                div()
                    .pl_4()
                    .text_xs()
                    .italic()
                    .text_color(theme.muted_foreground)
                    .child(TextView::new(&body).selectable(true))
                    .into_any_element()
            });
            // The one-line preview comes back once the body has folded away,
            // so the text never shows twice.
            let folded = body.is_none();
            v_flex()
                .w_full()
                .gap_1()
                .child(
                    h_flex()
                        .id(("think", ix))
                        .gap_1()
                        .cursor_pointer()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(crate::motion::chevron(("think", ix), expanded, window, cx).xsmall())
                        .child("Thinking")
                        // `row_copy` keeps only this line.
                        .when(folded, |d| d.child(div().italic().child(text)))
                        .on_click(toggle),
                )
                .children(body)
                .into_any_element()
        }

        ChatItem::Tool { .. } => unreachable!("drawn above"),

        ChatItem::Permission {
            tool_name,
            input,
            reason,
            mcp_server,
            decision,
            ..
        } => {
            let pending = decision == Decision::Pending;
            let trust = pending
                .then(|| {
                    session
                        .read(cx)
                        .trust_target(mcp_server.as_deref())
                        .map(str::to_string)
                })
                .flatten();
            let respond = |choice: PermissionChoice| {
                let session = session.clone();
                move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                    session.update(cx, |s, cx| s.respond_permission(ix, choice, cx));
                }
            };
            let edited = session.read(cx).edit_paths(ix);
            let keys = session.read(cx).shows_keys(ix);
            card(&theme, pending, cx)
                .child(
                    h_flex()
                        .gap_2()
                        .child(match edited.is_empty() {
                            true => icon_tile(IconName::SquareTerminal, &brand),
                            false => icon_tile(gpui_kit::assets::IconName::Pencil, &brand),
                        })
                        .child(div().font_semibold().child(format!("Allow {tool_name}?"))),
                )
                .child(match edited {
                    paths if paths.is_empty() => mono_block(
                        SharedString::from(format!("permission-input-{sid}-{ix}")),
                        clip(&tool_summary(&tool_name, &input), 2000),
                        cx,
                    )
                    .into_any_element(),
                    paths => edit::render(session, ix, paths, true, window, cx),
                })
                .when_some(reason, |d, r| {
                    d.child(div().text_xs().text_color(theme.muted_foreground).child(
                        SelectableText::new(
                            SharedString::from(format!("permission-reason-{sid}-{ix}")),
                            r,
                        ),
                    ))
                })
                .child(if let Some(field) = refuse::render(session, ix, cx) {
                    field
                } else if pending {
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            crate::design::button(("allow", ix))
                                .label("Allow")
                                .small()
                                .primary()
                                .when(keys, |b| b.child(design::key_hint("↵", KeyOn::Accent, cx)))
                                .on_click(respond(PermissionChoice::Allow)),
                        )
                        .child(
                            crate::design::button(("always", ix))
                                .label("Always allow")
                                .small()
                                .secondary()
                                .tooltip(always_tooltip(&tool_name))
                                .when(keys, |b| b.child(design::key_hint("⇧↵", KeyOn::Filled, cx)))
                                .on_click(respond(PermissionChoice::AllowAlways)),
                        )
                        .when_some(trust, |d, server| {
                            d.child(
                                crate::design::button(("trust", ix))
                                    .label(format!("Trust {server}"))
                                    .small()
                                    .secondary()
                                    .tooltip("Run all of this MCP server's tools without asking, in every session")
                                    .on_click(respond(PermissionChoice::TrustServer)),
                            )
                        })
                        .child(
                            crate::design::button(("deny", ix))
                                .label("Deny")
                                .small()
                                .ghost()
                                .when(keys, |b| b.child(design::key_hint("Esc", KeyOn::Plain, cx)))
                                .on_click(refuse::start(session, ix)),
                        )
                        .into_any_element()
                } else {
                    decided(&theme, decision, remote_mark(session.read(cx), ix))
                })
                .into_any_element()
        }

        ChatItem::Plan {
            input, decision, ..
        } => plan::render(session, ix, input, decision, cx),

        ChatItem::Question { input, .. } => {
            let session = session.clone();
            let key = SharedString::from(format!("question-{sid}-{ix}"));
            window
                .use_keyed_state(key, cx, |window, cx| {
                    QuestionCard::new(session, ix, &input, window, cx)
                })
                .into_any_element()
        }

        ChatItem::ReviewFindings { .. } => {
            let session = session.clone();
            let key = SharedString::from(format!("review-{sid}-{ix}"));
            window
                .use_keyed_state(key, cx, |window, cx| {
                    crate::review_card::ReviewCard::new(session, ix, window, cx)
                })
                .into_any_element()
        }

        ChatItem::Elicitation { request, .. } => {
            let session = session.clone();
            let key = SharedString::from(format!("elicitation-{sid}-{ix}"));
            window
                .use_keyed_state(key, cx, |window, cx| {
                    crate::elicitation_card::ElicitationCard::new(session, ix, request, window, cx)
                })
                .into_any_element()
        }

        ChatItem::McpRequest { request, .. }
            if crate::graph_card::GraphRequestView::is(&request) =>
        {
            let session = session.clone();
            let key = SharedString::from(format!("graph-request-{sid}-{ix}"));
            window
                .use_keyed_state(key, cx, |_, _| {
                    crate::graph_card::GraphCard::new(session, ix, &request)
                })
                .into_any_element()
        }

        ChatItem::ComputerAccess {
            request, decision, ..
        } => crate::computer_use::card::render(session, ix, &request, decision, cx),

        ChatItem::McpRequest { request, .. } => {
            let session = session.clone();
            let key = SharedString::from(format!("mcp-request-{sid}-{ix}"));
            window
                .use_keyed_state(key, cx, |window, cx| {
                    McpCard::new(session, ix, &request, window, cx)
                })
                .into_any_element()
        }

        ChatItem::Result {
            is_error,
            duration_ms,
            num_turns,
            input_tokens,
            output_tokens,
            at,
            files,
            ..
        } => {
            let footer = h_flex()
                .w_full()
                .gap_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(
                    Icon::new(if is_error {
                        IconName::CircleAlert
                    } else {
                        IconName::CircleCheck
                    })
                    .xsmall()
                    .text_color(if is_error {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    }),
                )
                .child(format!(
                    "{:.1}s · {} · {} in · {} out{}",
                    duration_ms as f64 / 1000.0,
                    crate::text::count(num_turns as usize, "turn", "turns"),
                    human_tokens(input_tokens),
                    human_tokens(output_tokens),
                    at.map(|at| format!(" · {}", turn_files::finished(at, chrono::Local::now())))
                        .unwrap_or_default(),
                ));
            if files.is_empty() {
                return footer.into_any_element();
            }
            v_flex()
                .w_full()
                .gap_2p5()
                .child(turn_files::render(session, ix, &files, cx))
                .child(footer)
                .into_any_element()
        }

        ChatItem::Notice { kind, text, action } => {
            let color = match kind {
                NoticeKind::Error => theme.danger,
                NoticeKind::Warning => theme.warning,
                NoticeKind::Info => theme.info,
            };
            let actions: Vec<_> = match action {
                None if session.read(cx).retries_at(ix) => {
                    let session = session.clone();
                    vec![
                        crate::design::compact_button(("notice-retry", ix))
                            .icon(Icon::new(gpui_kit::assets::IconName::RotateCw))
                            .label("Retry")
                            .xsmall()
                            .primary()
                            .tooltip("Send the message again")
                            .on_click(move |_, _, cx| {
                                session.update(cx, |_, cx| {
                                    cx.emit(crate::session::SessionEvent::RetryTurn)
                                });
                            }),
                    ]
                }
                None => Vec::new(),
                Some(NoticeAction::McpSignIn { server }) => {
                    let session = session.clone();
                    vec![
                        crate::design::compact_button(("notice-sign-in", ix))
                            .label("Sign in")
                            .xsmall()
                            .primary()
                            .tooltip("Sign in to this MCP server in your browser")
                            .on_click(move |_, _, cx| {
                                let server = server.clone();
                                session.update(cx, |s, cx| s.request_mcp_sign_in(server, cx));
                            }),
                    ]
                }
                Some(NoticeAction::ProviderSignIn { provider }) => {
                    let session = session.clone();
                    let disabled = session.read(cx).read_only();
                    vec![
                        crate::design::compact_button(("notice-provider-sign-in", ix))
                            .label("Sign in")
                            .xsmall()
                            .primary()
                            .disabled(disabled)
                            .tooltip("Sign in again in your browser, then send the message again")
                            .on_click(move |_, _, cx| {
                                let provider = provider.clone();
                                session
                                    .update(cx, |s, cx| s.request_provider_sign_in(provider, cx));
                            }),
                    ]
                }
                Some(NoticeAction::Oversized { compact, clear }) => {
                    let disabled = !session.read(cx).can_recover();
                    let mut buttons = Vec::new();
                    if compact {
                        let session = session.clone();
                        buttons.push(
                            crate::design::compact_button(("notice-compact", ix))
                                .label("Compact & continue")
                                .xsmall()
                                .primary()
                                .disabled(disabled)
                                .tooltip(
                                    "Summarise the conversation without its images, then carry on",
                                )
                                .on_click(move |_, _, cx| {
                                    session.update(cx, |s, cx| s.compact_and_continue(cx));
                                }),
                        );
                    }
                    if clear {
                        let session = session.clone();
                        buttons.push(
                            crate::design::compact_button(("notice-clear", ix))
                                .label("Start new conversation")
                                .xsmall()
                                .disabled(disabled)
                                .tooltip("Clear the conversation; the transcript stays here")
                                .on_click(move |_, _, cx| {
                                    session.update(cx, |s, cx| s.start_new_conversation(cx));
                                }),
                        );
                    }
                    buttons
                }
            };
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .px_3()
                .py_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(color.opacity(0.5))
                .bg(color.opacity(0.08))
                .text_xs()
                .text_color(theme.foreground)
                .child(div().flex_1().min_w_0().child(SelectableText::new(
                    SharedString::from(format!("notice-{sid}-{ix}")),
                    clip(text.trim(), MAX_BLOCK_CHARS),
                )))
                .children(actions)
                .into_any_element()
        }
    }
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

/// A small icon on a soft accent tile, heading a card.
pub(crate) fn icon_tile(icon: impl Into<Icon>, brand: &design::Brand) -> Div {
    div()
        .size(px(24.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(brand.accent_soft)
        .child(icon.into().xsmall().text_color(brand.accent_text))
}

/// What a permission card's "Always allow" covers.
fn always_tooltip(tool_name: &str) -> String {
    match tool_name {
        "Bash" => "Allow this exact command for the rest of the session".into(),
        tool => format!("Allow {tool} for the rest of the session"),
    }
}

/// Who answered card `ix` from another device, if one did.
pub(crate) fn remote_mark(s: &Session, ix: usize) -> Option<crate::store::RemoteMark> {
    let id = crate::transcript::card_request_id(s.record.items.get(ix)?)?;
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
        .child(match mark {
            Some(mark) if decision != Decision::Pending => format!(
                "{} from {} · {}",
                decision_label(decision),
                mark.device,
                mark.at.with_timezone(&chrono::Local).format("%H:%M")
            ),
            _ => decision_label(decision).to_string(),
        })
        .into_any_element()
}

/// The transcript's last row while the agent works: what it's doing, for how
/// long, and how many tokens it has produced.
fn turn_status_row(sid: &str, indicator: &TurnIndicator, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let brand = design::brand(cx);
    let lead = match indicator.activity {
        // A ring, like the sidebar's: waiting differs in shape, not just color.
        Activity::WaitingForYou => div()
            .size(px(7.))
            .rounded_full()
            .border_1()
            .border_color(brand.accent)
            .into_any_element(),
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

pub mod artifact;
pub(crate) mod findings;
mod gallery;
pub use gallery::open_image;
mod container_prep;
pub(crate) mod edit;
pub(crate) mod peek;
mod plan;
mod refuse;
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
