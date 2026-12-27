# Girard design language

Girard is a calm, dense, light-first desktop app for running coding agents. The look is modeled
on the ChatGPT desktop app: neutral surfaces, quiet chrome, and the conversation in the middle.
Orange is the only brand color, and it means "live" or "do this".

Mockups:
- [`docs/design/girard-main.html`](docs/design/girard-main.html): the main screen in light and dark (appearance controls in the preview toolbar).
- [`docs/design/girard-buttons.html`](docs/design/girard-buttons.html): every button variant and state.
- [`docs/design/girard-composer.html`](docs/design/girard-composer.html): the composer, variant E (quiet line + setup chip) of five, in each state and mode.
- [`docs/design/girard-oauth-page.html`](docs/design/girard-oauth-page.html): the page an OAuth sign-in redirect lands on, variant D (connection) of four (A quiet note, B status card, C brand band, D connection), in each state and appearance. The shipped page is `crates/mcp_client/src/oauth/page.html`.

They're standalone HTML, with tokens as CSS variables matching this document, so edit them directly
to iterate. Earlier rounds and the rejected directions are on the design canvas, the header band
on its "Round 4 · Unified headers" page (variant B):
https://claude.ai/artifact/9EVxJpXJ9sbyz1Nct5vBx3

The sidebar has a canvas of its own, with the option chosen and its states and menus on the
"Round 2 · Project switcher in full" page: https://claude.ai/artifact/X11xskZwaMZUwi9JfYzKVR

The ticket card's options are on their own canvas (variant C · Status band):
https://claude.ai/artifact/TaTWriXWKLj172DcihVGkN

The Kanban autopilot's directions are on another (variant E · toggle and progress strip, which
combines C and D): https://claude.ai/artifact/Cs7NRpYEqEg4J5CU8rbwVJ

The board's resource meter has its four directions on one more (variant B · Usage meters):
https://claude.ai/artifact/SPwEfz9iVaedLUvmhoX1nY

The ticket strip in a conversation was chosen from header options (variant D · stage strip):
https://claude.ai/artifact/H5oLYj2Ss9dMuecMfCULD9

The main pane's header, the same in every view, was chosen from four variants (variant B · Title
band and toolbar), autopilot's place in it from two (1 · Merged, which replaces the strip above)
and the canvas's name from four (variant A · Name before the tabs):
https://claude.ai/artifact/BRZ3WXCEi4y5oNHuZH6tru

Switching between a ticket's conversation and its code review was chosen from four directions
(variant D · Live peek card): https://claude.ai/artifact/TsPDwgJpPBMMPwikhJ1h9H

Ticket attachments were chosen from four directions (variant A · tray under the description):
https://claude.ai/artifact/EzYGgPzoPbxHQFvvjSUifR

Remote access is designed on two canvases. The desktop one has Settings › Remote access in two
directions (A one column, B connection card), the pairing QR and approval dialogs, and remote
actions in the transcript: https://claude.ai/artifact/AkU85vJKxaJUCjYh6ZBw8J. The iOS app
(Needs you, sessions, transcript, cards, board, pairing, notification, settings) has its own:
https://claude.ai/artifact/YTpc6P2fS9zZ933n6AojyZ. Girard controlling another Girard was chosen
from three directions (variant A · a Remote computers fold in the sidebar tree), with the remote
session, its cards, pairing and states: https://claude.ai/artifact/MU8R6Gu8cnpzaCQKGJ993v

The iOS app's code changes, Autopilot and task list each had four directions:
https://claude.ai/artifact/YWjD8FbxXWQb2Ukd81itiY. Chosen: changes D · Strip and sheet, board
C · Pill and setup line, with one pill for the agent or a custom model, and progress D · Ring in
the title. Page 4 draws the picks in detail.

Its Markdown and its canvas for files and web pages each had four directions:
https://claude.ai/artifact/AzjD1ynh91wFNgfvcVQoQP. Chosen: Markdown C · Expand (long tables and
code are cut in the chat and open full screen) and canvas A · Folder sheet.

MCP servers' protocol and capabilities, and adding a server from its URL, were chosen for MCP
2026-07-28 (variant B · Capability tabs): https://claude.ai/artifact/KxaQ8jWarU3iH7BWf3F1kE

The 22 small comforts of the QoL pass each have four directions on one canvas, a page per
feature: https://claude.ai/artifact/6ZvKVAAam1BH3QYVLTnM59. The variants chosen are named where
the components are described below.

The icon picker was chosen from four directions (variant D · Popover at the icon), with the
agent editor's header before and after: https://claude.ai/artifact/EVfBdo8RTjGACnZ97xZn52

Settings › Auto mode was chosen from five directions (variant E · decider cards under a "Who
decides now" matrix): https://claude.ai/artifact/N6jVjhAw3m8DkPSooWmZzX

Ollama's local models were chosen from four directions (variant A · Inside the provider row),
with the states, an agent on a local model in the sandbox, and the architecture:
https://claude.ai/artifact/5sggGXgHjQa58UWU8Tdj6W

The side chat (`/btw` and the palette's Chat) was chosen over two rounds: round 1 tried four
directions (A /btw sheet, B scratch popover, C canvas tab, D inline aside) and round 2 drew
four of both modes on one component, choosing V1 · One sheet, two anchors (the "Round 2 · Two
modes" page): https://claude.ai/artifact/Af9WMPusDBCvf22hR2Wtoo

Subagent transparency has two pages of four directions each: the chat's active subagents
(variant B · Chips with a peek card) and the canvas's inspector (variant A · List and
timeline): https://claude.ai/artifact/EbsxNBweyxwdcohZ9G8LAP

## Principles

1. **Flat.** No gradients, inner highlights, bevels or drop shadows on controls. Depth comes
   from fills and 1px hairlines. Only floating layers (popovers, menus, dialogs) cast a shadow.
2. **Dense, not cramped.** 15.4px base text, 32px rows and buttons, a scaled spacing rhythm. Fit a lot
   on screen and keep the rhythm regular.
3. **Neutral first, orange with intent.** Surfaces are grays. Orange marks what is live (a
   running session, a card waiting for you, the send button) or the one main action in a group.
   If everything is orange, nothing is.
4. **Quiet chrome.** Secondary actions are gray fills or plain text. Borders are hairlines.
   The transcript gets the contrast.
5. **Light and dark are equals.** Every token has both values, and the app follows the system
   appearance live by default. A saved Light or Dark choice overrides it.

## Color

The palette lives in [`crates/girard/assets/themes/girard.json`](crates/girard/assets/themes/girard.json)
(gpui-component theme keys). The brand orange tokens, which the theme has no slots for, are in
[`crates/girard/src/design.rs`](crates/girard/src/design.rs) (`design::brand(cx)`).

### Neutrals

| Token (theme key) | Light | Dark | Use |
|---|---|---|---|
| `background` | `#FFFFFF` | `#1F1F1F` | Main pane, cards, composer |
| `sidebar.background` | `#F9F9F9` | `#171717` | Sidebar, title and status bars |
| `muted.background` | `#F4F4F4` | `#2A2A2A` | User bubble, queued messages, code blocks, row hover |
| `secondary.background` | `#F0F0F0` | `#2F2F2F` | Secondary buttons |
| `sidebar.accent.background` | `#ECECEC` | `#2C2C2C` | Selected sidebar row |
| `border` | `#E6E6E6` | `#333333` | Hairlines, card outlines |
| `foreground` | `#0D0D0D` | `#ECECEC` | Body text |
| `muted.foreground` | `#5D5D5D` | `#B4B4B4` | Secondary text, metadata, icons |

### Brand orange

The orange is the default accent. Settings › Appearance offers seven more
presets (no red, which would make pending items read as errors) and any
custom hex (`design::Accent`, saved in `accent.json`). For another accent,
`design::brand` derives the tokens per appearance: a fill too faint on the
background (under about 1.9:1, the default orange's contrast on white) is
darkened or lightened there; `accent_text` is stepped toward black or
white until it reaches 4.5:1 on both the background and `accent_soft`;
`on_accent` is whichever of `#1A1100` and white contrasts more. Every
accent-colored key in `girard.json` follows it (ring, selection, the
primary tints below, active list and table rows, sliders, progress,
active borders, drag and drop, links), set by key so `warning`, which
shares a value with dark `link`, stays. A blue accent moves the progress
blue to green so "needs you" and "in progress" stay apart. The settings
say when a custom color was adjusted or sits close to the error red. Read
the accent through `brand(cx)`, never a literal.

| Token | Light | Dark | Use |
|---|---|---|---|
| `ACCENT` / `brand.accent` | `#FFA500` | `#FFA500` | CSS `orange`. Live status: spinners, the "needs you" ring, usage bars, the send button, switches that are on, focus ring, selection |
| `brand.on_accent` | `#1A1100` | `#1A1100` | Text and icons on solid orange. White on orange fails contrast, so never use it |
| `brand.accent_text` | `#9A5800` | `#FFB733` | Orange text and icons on the background (≥ 4.5:1) |
| `brand.accent_soft` | `#FFF2DB` | `#3A2A0E` | Soft fill behind accent text: badges, slash-command tokens, icon tiles, the selected option |

### Primary buttons (Tint)

| Theme key | Light | Dark |
|---|---|---|
| `primary.background` | `#FFE6BA` | `#45310C` |
| `primary.hover.background` | `#FFDB9C` | `#543B0F` |
| `primary.active.background` | `#FFD085` | `#614512` |
| `primary.foreground` | `#7A4500` | `#FFC266` |

`theme.primary` is this pale tint, not the brand orange. For orange, use `design::brand`.

### Status

| | Light | Dark |
|---|---|---|
| `success` | `#1A7F37` | `#5BD38B` |
| `danger` | `#B42318` | `#FF6B5A` |
| `warning` | `#C26A00` | `#FFB733` |
| `info` | `#5D5D5D` | `#B4B4B4` (neutral on purpose: orange already carries emphasis) |
| `progress.text` | `#1F5FAD` | `#7DB3FF` (Kanban "In progress" badge; blue so orange "needs you" stands out) |
| `progress.soft` | `#E6EFFB` | `#142A45` (fill behind `progress.text`) |

Diff colors follow success and danger: `+n` in success, `−n` in danger.

### Syntax

Code views (code editors, diffs, Markdown code blocks) use
[Catppuccin](https://catppuccin.com) syntax colors: Latte in light mode, Mocha in dark. Each
Girard theme carries them as its `highlight` section. They color text only; editor backgrounds
stay Girard's surfaces. Markdown headings are peach (`#FE640B` / `#FAB387`) at 700, which reads
apart from the brand orange.

## Typography

- **UI typeface: [Figtree](https://fonts.google.com/specimen/Figtree)** (400/500/600, SIL OFL).
  It's decided and used in the mockups, but not implemented yet: the app still uses the system
  UI font until Figtree is bundled and registered (`cx.text_system().add_fonts` plus
  `font.family` in the theme).
- **Code, paths, commands, tokens:** the platform mono font. The mockups use Geist Mono as a
  stand-in.
- **Base size:** 15.4px (`font.size`), so `text_sm` ≈ 13.48px and `text_xs` ≈ 11.55px.
  - Prose and messages: `text_sm`.
  - Metadata, tool rows, badges and buttons: `text_xs`.
- **Weights:**
  - 400 for body text.
  - 500 for labels and the active row.
  - 600 for titles and badge text.
  - Never use bold for whole paragraphs.
- Titles stay small (15.4–16.5px, 600). Hierarchy comes from weight and color, not size.

## Shape, spacing and elevation

- **Radii:**
  - `radius` 7px: buttons, rows, inputs, tool rows.
  - 9px: queued-message cards.
  - `radius.lg` 11px: cards, user bubble, composer, popovers.
  - Pills and circles only for status dots.
- **Spacing:** relative spacing inherits the 15.4px rem (10% larger). Fixed major dimensions round to the nearest 4px; do not scale relative spacing twice.
  - Sidebar rows and standard buttons are 32px high; compact buttons are 28px.
  - Card padding is `p_3` (11.55px at this rem). Transcript and composer share a 948px maximum width and `px_4` outer gutters.
  - Gaps: 4.4px between consecutive tool rows, 17.6px around prose, 36px before a user message.
- **Elevation:** none on controls (`shadow: false` in the theme). Hairline borders separate panes.
  Popovers and menus get a single soft shadow.

## Buttons

All buttons are flat fills with no border, highlight or shadow. Height is 32px (standard) or
28px (compact), with 7px corners. Use `design::button` / `design::compact_button` for app-owned dimensions and the gpui-component variants; the theme gives them these
looks:

| Variant | Look | Use |
|---|---|---|
| `.primary()` | Soft orange tint, dark orange text | The single main action in a group: Allow, Approve, Submit, Save, Steer |
| `.secondary()` | Gray fill | Other actions: Always allow, Cancel in dialogs, Add…, Retry, Copy |
| `.ghost()` | Text only, gray fill on hover | Minor or destructive-by-dismissal actions: Deny, Keep planning, Edit, row icons, pickers |
| `.danger()` | Red tint | Destructive confirmations only |

Rules:
- Every button names its variant. The default variant draws an input-style border, which is
  not part of the language.
- **One primary per group.** Order: primary first, then secondary, then ghost.
- **Icon-only buttons** are ghost and need a tooltip.
- **Send button** (`SendButton`): a 32px square, solid `brand.accent` with an `on_accent`
  arrow, for both Send and Queue. While busy with an empty composer it becomes Stop: a
  `secondary` gray fill with a square (one step lighter, `secondary.hover`, in dark mode so it
  reads against the composer). If the agent ignores the interrupt for 3s, Girard ends the process. A rounded ring in `brand.accent` ripples out to 40px while
  the agent works. The ring is an overlay: all three states keep the same 32px bounds, aligned
  with the Attach button in the composer's input row. The pickers sit in the caption under the
  box, so Send/Stop never moves.

## Segmented choices

A choice between two to four modes, such as the board's Manual | Autopilot or the composer's
mode switch, is a
`design::segmented` track (28px, `sidebar.accent.background`, 8px corners, 2px inset) of
`design::segment`s (24px, 6px corners, `text_xs` 600). The chosen segment is lifted on
`background` in `foreground`, the others are `muted.foreground`. A mode that means live work
marks itself chosen with `accent_text` and a 7px `brand.accent` dot; one that changes what
happens next, such as plan mode, is a `design::accent_segment`, `accent_text` on `accent_soft`
like a primary button. Each segment has a tooltip
saying what it does. Use a switch for a plain on/off setting.

## Switches

Use `design::switch`, never `Switch::new`. Off is a neutral gray track (`switch.background`,
`#D4D4D4` / `#4A4A4A`); on is solid `brand.accent`. The thumb is white in both states, and a
disabled switch fades its track to 50%. The component's default on color, the pale `primary`
tint, is too faint to tell on from off.

## Components

- **Sidebar.** A permanent rail of project tiles, and beside it a panel showing one project or Automations. 296px wide in all by default, the rail taking 56px.
  - **Rail.**
    - Its header holds the 20px logo, or the expand toggle while the panel is collapsed.
    - Project tiles by name show the project's icon, or their initial without one, then **+** (Open Folder…, Clone from GitHub…, New Project…), a divider and the Automations tile. A collapsed rail starts with a search tile. The list scrolls when it overflows; Theme and Settings stay at the bottom.
    - Corner badges keep the status shapes: a filled orange dot while working, an orange ring while waiting for you, a danger dot on error, and a filled green dot when something finished since you looked and nothing more urgent shows. A project's badge counts the sessions it lists, code reviews included, and its automations; the Automations tile counts every automation and the skills sync chat.
    - A tile's tooltip says what it's up to ("infra: 1 Review, 1 working"), and right-clicking a project opens its menu.
    - Expanded, choosing a project reopens the session it last showed, or its board, and choosing Automations leaves the main pane alone, since it has no screen of its own.
    - Collapsed, a click opens a 288px menu beside the tile, and nothing switches until a row is chosen: the name, Kanban and Orchestrator, then Needs you, Working, Finished and Idle, each code review indented under its ticket's row, with a submenu for the project's automations. What's on screen is marked with `sidebar.accent.background`, and so is the view another project would reopen, labelled "Last view". The Automations tile lists every automation the same way, by status. Choosing a row keeps the rail collapsed. Cmd/Ctrl+K still switches without a menu: a project reopens its last view and stays collapsed, and Automations opens the panel.
  - **Top rows.** The tree starts with **Home** (LayoutDashboard) and **All Boards** (Kanban), then a rule. All Boards' trailing slot shows a muted count of the tickets waiting for you across projects (waiting, ready or failed), hidden at 0. The rail has an All Boards tile right after Home's.
  - **Panel header.** The name (600), then `⋯` for a project (Open Kanban, Rename, Project settings…, Analytics…, Reveal, Remove project…) or **+** for Automations, then the collapse toggle. Rename happens in place here.
  - **Project panel.** Kanban and Orchestrator, then Needs you (waiting and failed, with an accent count badge), Working and Idle (each by most recent), and a folded Automations row ("n Review" while one waits). Idle Done tickets aren't listed, not even while open; the board's Done column and the command palette reach them. A Done ticket with something going on is listed by its status. A folded row still shows the session that's open. Empty groups disappear, and a session moves between groups as its status changes.
    - **Finished** sits between Working and Idle: conversations whose turn ended while you looked elsewhere (`SessionRecord::unseen`). Its muted label has **Mark as seen** (compact, ghost) at its right end, its rows a 14px green check in the icon slot, and Idle gets a label only under it. A row leaves when it's opened in the focused window or works again. A folded project shows the check and the count instead; an automation keeps its row in the Automations fold, with the check, listed even while folded. Code reviews, the Home brief, the skills sync and Done tickets don't join: they report elsewhere. Cmd/Ctrl+Shift+J goes to the next conversation that needs you, then the next finished one.
    - A ticket's code review is an indented row right under its ticket, and the ticket is grouped by the more urgent of the two, so a working review lists its idle ticket under Working; a Done ticket is left out only while both are idle. The review is deleted when the ticket reaches Done, keeping only its usage. A review whose ticket session is gone is listed on its own, with its full title. The rail counts a ticket and its review once, by the more urgent status, as the groups do.
  - **Automations panel.** Needs you, Running, Scheduled (soonest first), Paused and Background (skills sync). Each row has a 14px tag of its project. Hovering swaps the trailing slot for Run now and settings; the context menu has Run now, Pause or Resume, Flag and settings.
  - **Search.** A 32px `muted` field under the header filters the panel by title, ignoring case and leaving out idle Done tickets, and marks what it finds with `sidebar.accent` and 600. In a project, This project / All projects sets what it covers, and All projects groups results by project. A hit on a ticket brings its code review along; a review found on its own shows its full title. Esc or changing panel ends it, except that opening a hit from All projects keeps the search going for the next hit. Emptying the field returns the scope to This project. The command palette is the fuzzy search.
  - **Rows.** Single-line 32px on `sidebar.background`, with 7px corners. The selected row uses `sidebar.accent.background`, and hover uses the same at 50%.
    - One 16px slot holds the status or the icon. Working: orange spinner. Needs you: 7px orange ring. Error: danger dot. Idle: the icon (Orchestrator: house; sessions: their agent or harness logo; a code review: a muted corner-down-right arrow).
    - A code review's row is indented 12px more and titled **Code review**. It has no delete button, since it goes with its ticket, and its context menu offers Flag, **Open ticket conversation** and **Show on Kanban**. A review left without its ticket is listed under Idle and can be deleted like a session.
    - The trailing slot holds the age, swapped for a delete button on hover. A session waiting for you outside the Needs you group shows a **Review** badge (`accent_soft` / `accent_text`) instead of the age.
    - Group labels are 28px and `text_xs`, muted with their count, except Needs you in `foreground` (600).
  - **Flags** mark sessions to come back to: a 12px Lucide flag in `accent_text` after the title (tooltip "Flagged") on session, Orchestrator and automation rows, and in a Kanban card's title row. Flagging leaves the row where it is. Right-click a row or card for **Flag** / **Unflag**, then a ticket's worktree actions, then its own action: Delete for sessions and cards, settings for automations. A card's ⋯ button opens the same menu. A ticket keeps the flag, so it shows on the card and its session alike.
  - **Footer.** The active model provider's quota card sits above a 64px footer of provider buttons, 32px squares with centered 20px artwork that scroll horizontally and open the provider's full usage. The card minimizes to a chip in the footer.
  - **Keyboard.** Cmd/Ctrl+K lists projects first, the last one in view first and the current one last, so Cmd/Ctrl+K then Enter goes back to the previous project; a project named like the query stays on top of the results. Cmd/Ctrl+{ and } and Cmd+Alt+1–9 (Alt+1–9 outside macOS) walk the rows in the panel. Cmd/Ctrl+1 opens Home and Cmd/Ctrl+2 All Boards.
  - **Panel edges.** The sidebar and canvas share one handle.
    - It's a 9px grab area across the edge, drawn over both sides so the scrollbar stays free: a 1px `border` hairline at rest, a full-height 2px `foreground` line at 40% on hover, and 2px `brand.accent` while dragging. A tooltip names what it does.
    - While dragging, a readout beside the pointer gives the width and says when it reaches a limit ("276px, minimum").
    - The sidebar resizes between 276px and 536px, and double-clicking the edge restores the default. Past the snap point the panel holds its minimum width at 35% opacity, the line follows the pointer and the readout says "Release to collapse"; it only collapses on release, sliding to the rail. The rail's edge drags open too. The canvas does the same with "Release to hide". Collapsing, expanding, showing and hiding slide (see Motion). Widths persist.
- **Canvas.**
  - A right-hand panel of tool tabs (Diff, Files, Markdown, Browser, Terminal), hidden by default. The
    toggle (panel-right icon) is the last button in every view's header band;
    Cmd/Ctrl+Shift+B also toggles it.
  - With focus in the canvas, Cmd/Ctrl+W closes the shown tab as its × does, from a terminal or
    page too, and hides the canvas once no tab is left. It asks first when a terminal runs a
    program, which may have a use of its own for the key. Focus stays on the canvas as tabs
    close, so the key repeats. A click below the tab strip puts it there when the tool takes no
    focus itself; the tab strip and the resize handle leave it where it is.
  - 420px wide; drag the left edge to resize it from 320px up to nearly the whole window: it
    stops where the conversation or board would get narrower than 400px (`MAIN_MIN_WIDTH`).
    A narrower window narrows a wide canvas to keep that room, down to the canvas's own 320px.
    Dragging below half the minimum hides it completely, and double-clicking the edge restores
    420px. Open state and width persist.
  - A ghost chip ahead of the tabs names what they belong to, with an 18px `border` divider after
    it: the project's picture and name; an automation's calendar mark and name, or the folder's,
    outside a project; or a monitor and "This computer". The name truncates at 120px. Its tooltip
    has the folder, which a click opens.
  - Home, All Boards and sessions on other computers share one canvas, "This computer". It offers
    only Browser and Terminal, since it has no project, and its terminals start in the home folder.
  - Tabs belong to the project (or to the agent outside one) and persist. The strip scrolls to keep
    the shown one in sight. Pill tabs (28px, 7px
    corners) show the tool icon and label; the shown one is filled `background` and keeps its ×,
    the rest are muted and show their × on hover. **+** follows the tabs and opens a menu of tools,
    and the same tool can be open more than once. A tab working in a ticket's worktree has a small
    muted `git-branch` after its label, and its tooltip adds the ticket's title. With no tabs, the body offers a button per tool.
  - Subagents (subagents canvas, A) follows the open session's subagents live; Girard doesn't
    save them, so the tab empties after a restart. A list on the left (34% of the canvas,
    150–220px) groups them under "This turn" and "Earlier this run", each row a status mark,
    the name, the clock and the description, nested ones indented 12px; the selected row is
    `sidebar.accent.background`. The right side has the name and Stop (background subagents
    only), a muted `text_xs` line of tags (kind, Background) and stats (status and clock, model,
    tool calls, tokens, files edited), and the prompt in a `muted` block clamped to three lines,
    which a click opens. Under it a timeline of steps on a hairline rail: thinking in italic
    muted, tool rows (name, mono summary, then duration, `+n −n` for writes or "Failed" in
    `danger`), text, and the result in a bordered box ("Returned to the main agent"). Failed and
    running calls show their output's last 40 lines; a click toggles any. The running step has
    the spinner, and the steps stay scrolled to the end until you scroll up. "Follows live" or
    "Done after m:ss" sits in the footer.
  - Files is a tree of 24px rows indented 12px per level: chevron, Lucide folder or file icon,
    the name in `text_sm`, and a trailing git status letter in the diff colours (success for
    new, warning for modified, danger for conflicts). Folders with changes inside get a warning
    dot with a tooltip; ignored entries are muted. Selection and hover follow the sidebar rows.
- **Header band.** The sidebar, main and canvas headers form one 44px band on
  `sidebar.background` with one hairline under it; every column starts from
  `design::header_bar`, so their lines always meet. One line each, no wrapping: titles truncate.
  - The main pane's is the same in every view (`main_header::MainHeader::band`), 8px in from the
    sides: crumbs, status, the resource meter, and the canvas toggle while the canvas is closed
    (an open canvas has it in its own header). What a view can do is in the toolbar under it.
  - Crumbs are muted (500, a 16px picture first) with chevrons between them, and the last is the
    view's own name (600): project › session, project › Kanban, Home › All Boards, computer ›
    project › session, "Automations" › automation, or just Home (with the date) and Girard (no
    session). A crumb is a button only when it opens something: a session's project opens its
    board, and Home opens Home. A session's tooltip gives its full working folder.
  - A ticket's activity badge, or outside tickets a non-idle status word with the sidebar's
    mark, follows the title, then "*device* is watching" while a paired device follows it.
  - The resource meter is this computer's, also beside a session on another one: one ghost
    button with the count of agents working in every project (an `accent_soft` badge, gray at 0),
    then CPU and RAM as 44×6px bars with the agents' use in mono. A bar's orange is the agents'
    share of the computer, its gray everything else (`muted.foreground` at 45%), its `border`
    track what's free. Its popover repeats the bars with a legend, then lists working agents and
    the idle ones still running (62% opacity), each with CPU and memory bars relative to the
    busiest; a row opens its conversation. Open Processes shows where the canvas has that tab. It
    samples every 2s, or every 10s behind other windows. Without an agent running it reads only the
    computer's CPU and memory, scanning no processes; podman is asked only for sandboxed sessions.
- **Toolbar.** A 40px row (`design::TOOLBAR_HEIGHT`) on `background` with a hairline under it, under
  the band. Tools are 28px ghost buttons with an icon and a label (`main_header::tool`) at the
  left, with an 18px `border` divider between groups; facts and the next step are at the right.
  - Session: Find, Context, Run dev, Folder, then the tokens and cost. An automation's starts with
    Run now and Settings. A ticket's goes on with its steps and moves (see Ticket steps).
  - Kanban: Manual | Autopilot, the merge target, Worktree setup, the issue sync, Folder, then
    autopilot's ticket.
  - Home: Refresh, then when the brief was written and comes next. A session on another computer:
    only its harness and model. All Boards has its stage header there instead, and the pane
    without a session has no toolbar: its buttons are in the middle of the page.
- **Narrow panes.** What fits follows the main pane's width (`main_header::Room`).
  - Under 1240px, the tools of a ticket, and of a board whose autopilot has one, are icons with
    tooltips, and a ticket's usage moves to the Context button's tooltip. A read-only session has no such
    button, so its usage stays.
  - Under 920px, all tools are icons, the meter drops its bars, and a ticket shows only its current
    step, with all of them on hover.
  - Under 640px, the meter shows only the count, a session's project only its picture, Manual |
    Autopilot are icons, and autopilot's ticket loses its title.
- **User message.** Right-aligned `muted.background` bubble with 11px corners and no border.
- **Assistant message.** Plain prose with no container.
- **Tool rows.** Borderless 7px-radius rows: status icon, tool name (600), and a mono
  summary in muted text. `muted.background` on hover. Expanded details use mono blocks on
  `muted.background`.
- **Working row.** The transcript's last row while the agent works, 24px and one line in
  `text_xs`: an orange spinner (the orange ring while it waits for you), the activity
  (Thinking, Writing, Running *tool*, Working, Waiting for you) in `foreground`, then the
  turn's elapsed time and `↓ n tokens` in muted mono. Tokens are estimated from streamed
  text until the provider reports them. The row goes away when the turn's result appears.
- **Cards** (permission, plan, question).
  - A `background` fill with a 1px border, 11px corners and `p_3` padding.
  - The border is `ACCENT` at 55% while the card waits for the user, and `border` once decided.
  - The header is a 24px icon tile (`accent_soft` fill, `accent_text` icon) plus a 600 title.
- **Board columns.** 272px wide, scrolling sideways together. The **Backlog** comes first,
  on a `sidebar.background` fill outset 6px with 11px corners, an Inbox icon before its title,
  and a wider gap after it, set apart from the columns autopilot works through. Its title row
  holds **New**. Empty columns say what to do ("Add a ticket to prepare work", "Move tickets here
  to queue them").
- **All Boards.** Every project's board in one: a lane per project (in the sidebar's order) and a
  column per stage. The header's crumbs read Home › **All Boards**, and Home is a link.
  - A 32px stage header on `sidebar.background`, with a hairline under it: a 188px "Project"
    gutter, then seven equal columns (120px at the narrowest) reading "Label  total" (600, then
    the muted count across projects), split by 1px `border` lines. It stays put while the lanes
    scroll, and below 1028px the whole grid scrolls sideways.
  - A lane's gutter: a fold chevron, the 22px project tile and name (600; a click opens its
    board), a 4px bar split by stage, "n open · n done" (`text_xs`, muted), an `accent_soft`
    "n needs you" pill while any ticket waits, is ready or failed, and a ghost **+ New ticket**.
    The bar's segments go from greys (Backlog `border`, To Do muted at 50%) through the progress
    blue (Planning 45%, In Progress full, Code Review 70%) to `success` (Merging 55%, Done full),
    leaving the accent to what needs you, as on the board and in the sidebar. With a blue accent
    the progress colour turns green, so the two never match.
  - Cells hold 28px chips: `background`, a 1px `border`, 7px corners, then a 12px mark and the
    title, truncated. Marks: an idle muted ring, a waiting accent ring, the in-progress spinner, a
    ready green dot and a failed danger square. A cell shows four, then **+n more**, which expands
    it in place and becomes **Show less**. Done shows only "n done". Backlog cells sit on
    `sidebar.background`.
  - A folded lane is one row, its cells only counts. Folds are remembered.
  - The lanes scroll under the stage header, with their own scrollbar beside them. A drag over
    the header or past the view's edge drops nowhere.
  - Chips behave like cards: a click opens the ticket, right-click opens the card menu, and a drag
    follows the board's rules within its lane, landing before the chip under the pointer (a 2px
    accent line marks the place, the cell goes `accent_soft`). A drop on another lane is refused
    with the board's notice.
- **Autopilot's ticket.** While a board is on autopilot, its toolbar ends with the ticket it works on:
  a 24px `accent_soft` tile with a Bot icon in `accent_text`, the title (500, truncated at 280px),
  the current step and **Open conversation**, secondary, or primary while the ticket waits for you
  or is stuck on an error.
  - The current step is a 24px `accent_soft` chip in `accent_text` (600) with a still loader. While
    the ticket waits for you, the chip has the orange ring and "· waiting for you"; on an error, a
    danger dot and "· needs you". A pane under 920px leaves out the words.
  - Hovering the step shows all of them, Plan, Implement, Review, Fix n findings, Merge, Done,
    joined by 18px lines, over "n queued in To Do". Done steps get a `success` check, later ones
    are muted.
  - The ticket is autopilot's focus: the most finished one started, the rightmost column's top
    card.
  - Without a ticket, it says "Waiting for tickets: move them from Backlog to To Do".
- **Ticket steps.** A ticket's own conversation (not its code review's) has its steps and moves in
  the toolbar, after the tools, so the ticket moves on without the board.
  - The steps are autopilot's, drawn the same way, all in one line. Before work starts every step
    is muted; a Done ticket checks them all. A plan ready for approval shows as waiting for you.
  - At the right is the next move, a 28px button reading `Code Review →`. It is primary while
    the ticket is Ready and secondary otherwise, and its tooltip carries Cmd/Ctrl+Shift+Enter.
    Before it, a ghost button skips ahead where the card's menu can: Skip to Merging from In
    Progress, Start planning from the Backlog.
  - A move that can't run now is disabled, and its tooltip says why: the same reason the board
    gives. Merging and Done advance by themselves, so they show no button.
  - The shortcut and the command palette's "Move ticket to …", listed only while the move can
    run, make the same move. The conversation stays in front. A focused terminal or web page
    keeps the shortcut for its own program or page.
- **Interface size.** 80–150% in steps of 10. Settings › General has a stepper first: minus and plus (ghost,
  28px) around the size (600, 48px wide) on one `secondary` fill, **Reset** before it once the size isn't
  100%, and the keys as `key_hint`s in the description. The keys also show a pill: 40px high, centered
  96px below the top, `background` with a `border`, 11px corners and `shadow_md`; minus, the size, plus, a
  hairline, and **Reset** with its key. It leaves 1.5s after the last change, and stays under the pointer.
- **Running app.** The Launch tool in the conversation's toolbar, 28px. At rest a ghost **Run dev**; from
  the launch on, a segment with the app's port (`:4312`) and a chevron: a Loader on the secondary
  fill, muted, until the port answers, then a 7px dot and text in success on success at 10%. Its menu
  opens, shows and copies, then, under a separator, restarts and stops.
- **Quick ticket bar.** Cmd/Ctrl+N, from anywhere: a 560px dialog without a title or close button, 80px from the top like the command palette. A 16px Plus, the title field and the project picker (compact, secondary; the current project), then under a hairline its keys in `key_hint`s: Enter Backlog, Cmd/Ctrl+Enter To Do, Tab Add a prompt (the ticket form, with the title typed so far), Esc Close. A toast names where it went, with **Open**, and why when To Do refused it. A ticket with only a title sends the title as its prompt.
- **Side chat sheet** (variant V1 · One sheet, two anchors). A tool-less chat that never reaches the agent, kept in memory until Girard quits. One floating `popover.background` sheet with 11px corners, a 1px `border` and the popover shadow, at most 760px wide: `/btw <question>` in a session's composer anchors it above that composer, seeing a frozen digest of the session; Cmd/Ctrl+K → type → **Ask: …** opens it near the top of any view with no project (⌥↵ asks about the session in view instead). The palette lists the "Chat" rows after what the query matches, first only when nothing else does, and **Open chats** lists this run's chats. A 44px header: a mono `/btw` token in `accent_soft`/`accent_text` for a session's chat, the title (600) and a muted "sees ‹session› · no files, no tools" (or "no project · …"), the model picker (Sonnet-class by default), a ghost reset (only once the panel was dragged), a ghost – that minimises and a ghost ✕ that discards the chat. The sheet is a non-modal floating panel: dragging the header moves it and its edges and corners resize it (at least 360×220, the header and 120px of it always in the pane). Where it was left is saved in `ui-state.json` and every chat opens there, until reset or a double-click on the header puts it back in its default place. Turns follow the transcript's look (muted bubbles, plain prose); older turns fold into a hairline-bordered "So far · N turns summarised" row. A footer input with the send button, and key hints: Esc minimises (the chat keeps going), Cmd/Ctrl+Enter quotes the last answer into the session's composer, "Kept until Girard quits". Minimised chats are 28px pills in the main pane's bottom right (over the composer in a session), newest on the right, at most three and then a "+N" pill that opens the palette's Open chats: each shows a stepped spinner while answering, an accent dot for an unseen answer or a danger dot on failure, its title and a ✕; clicking one restores it and minimises the panel shown. One panel is open at a time.
- **Board filter.** In the board's toolbar after its tools, past a divider: a 180x28 search field on `sidebar.accent`, then two outlined 28px toggles with counts, **Needs you** (waiting, ready or failed, as All Boards counts) and **Flagged**, in `accent_soft` / `accent_text` while on. Every word typed must be in the title or issue, and the toggles narrow further. Columns then count "1 of 3", and one with nothing left says "Nothing matches here" in a dashed box. Esc clears the text. It lasts with the board until Girard closes. In a toolbar under 1060px (1640px while autopilot shows its ticket at the end) it folds into a ListFilter button, tinted while on, with the same controls in a popover. A card dropped under the last one shown lands right after it, before the hidden ones; Move to top and bottom use the whole column.
- **Code review card.** While a ticket is in Code Review, its conversation has a card over the
  composer that follows the reviewer, until the findings join the chat. The whole card opens the
  review, as Cmd/Ctrl+Shift+R does; its tooltip carries the key.
  - Its first line has a mark, the state (600), the reviewer ("Agent · Harness", with Thinking or
    Writing between steps), the turn's time in mono, and **Open review**, secondary. Under it are
    the reviewer's last three steps in 22px `text_xs` rows: an icon, the tool (600) and its input
    in mono, the earlier ones at 70%. What its sub-agents do isn't listed, only the call that
    runs them.
  - Marks are the sidebar's: the spinner (a `design::SpinnerView`, so turning it doesn't redraw the
    card) while it starts or works, the orange ring (`design::waiting_ring`) while it waits for you. Waiting also gives the card the `ACCENT` border, makes the button a primary
    **Answer**, and ends the steps with what the reviewer asks for.
  - A failed review has a danger mark, its reason on a line of its own, and a primary
    **Retry**, disabled with the reason when it can't run. Findings that wait for the ticket's
    agent to end its turn are counted there too.
  - The review's own conversation has a 40px bar in the same place, filled and cornered like the card: a chevron, the
    ticket's title (600), its stage, and **Back to ticket**. It stays once the review is over.
  - In the chat, the findings checklist's header opens the review too, with a chevron at its end.
- **Ticket cards.** A `background` card with a 1px `border` and 11px corners, led by a status band.
  - The band is 32px, tinted by the ticket's activity: Idle `muted` with a minus, Waiting for input `accent_soft` / `accent_text` with the orange ring, In progress `progress.soft` / `progress.text` with a turning loader (the stepped spinner, which a view over the cached board turns every 80ms while one shows, so the board itself isn't redrawn), Ready and Done `success` at 8% with a check, Error `danger` at 8% with a dot. After the word comes its age in the regular weight (`· 3h`): how long it has waited for you, else how long it has been in its stage, and in Done when it finished (`· 2h ago`, `· yesterday`). Ages refresh every minute. Its tooltip gives the activity's reason and, when no step is offered, what blocks it.
  - Done lists its newest first; a card dragged there keeps its place.
  - While autopilot is on, an idle To Do card's band shows its place in the queue in an 18px
    mono badge on `background` instead of the minus, reading "Up next" for the first and
    "Queued" after. It offers no move, which stays in `⋯`. The ticket autopilot is on has the
    waiting card's border, `ACCENT` at 55%.
  - At most one step button ends the band, a 24px `design::band_button` (`background` fill, 6px corners, 600), and only when there is something to do now. A waiting ticket offers Open review, or Answer, which opens its conversation. Then come recoveries (retrying a review, merge, setup or deletion, resuming a stopped agent), then the next move: a stuck ticket never offers only to move past what's wrong, even while its recovery is blocked. Moves read `Planning →`. Done offers none, and neither Delete nor Remove anyway, which skips a teardown, is ever the step.
  - Everything else is in the `⋯` menu (20px, ghost), which right-click also opens: the other workflow actions (a disabled one ends in a muted info icon whose tooltip says why), then Flag, then for a ticket with a worktree Copy branch name, Copy worktree path and an Open in … per installed editor (VS Code, Cursor, Zed), and a red **Delete** (Retry deletion… once a deletion failed).
- **Question options.** 1px `border` rows. A selected option gets an `ACCENT` border, an
  `accent_soft` fill and an `accent_text` indicator.
- **Edits** (QoL canvas, "Edit preview", B). Where a permission card or an opened edit row
  would show the call's input, each file gets a 32px `muted` line: chevron, its path in medium
  mono (relative to the session's folder), `+n −n`, and "Show change" in muted `text_xs` at the
  right. It starts folded and unfolds (`motion::reveal`) to the change inside a 1px `border`,
  drawn like the Diff tab's lines, with `⋯` between hunks. At 40 lines it stops: "n more lines"
  and **Show all** while the edit is being asked for, **Open diff** once it's made. A search
  match unfolds it and tints the line.
- **Diff tab** (QoL canvas, "Whole-branch diff", D). Two rows over the files:
  - A 42px row of steps that scrolls sideways: "Uncommitted", then the commits from the newest,
    as 26px chips with 6px corners in `text_xs` 600, joined by 10px hairlines. A picked step is
    `accent_soft` with `accent_text`, the others `muted`. What the branch merges into closes
    the row as plain muted text; picking it lights up every step. Without commits the row is
    gone.
  - A 34px row: what's picked ("2 commits selected", "Branch vs main"), the files and their
    `+n −n`, then Collapse all and Refresh at the right.
  - Each file's header ends in a ghost `⋯` menu.
- **Turn footer** (QoL canvas, "What this turn changed", D). `text_xs` muted at the left, under
  the reply it ends: a check (or the `danger` alert), time, turns, tokens in and out, and when it
  ended (with the day once that isn't today). A turn that edited files has a wrapping row of
  24px `muted` chips above it, 6px corners: the file's name in mono (with its folder when two
  share a name) and `+n −n`. Five, then "+n more". A chip opens the file's change in the canvas.
- **Queued messages.** `muted.background` blocks with 9px corners above the composer.
  Steer is primary; Edit and Cancel are ghost. While they're paused Steer is gone.
- **Quick open** (QoL canvas, "Quick open", B). The command palette with a 22px `muted` "Files ×"
  chip before the query: "Files in <project>" leads, everything else that matches follows. Opened
  with Cmd/Ctrl+K, files come last. In both, what matched of a title is in `accent_text` 600, and
  a changed file has its Git letter at the right.
- **Keys on cards** (QoL canvas, "Answer cards by keyboard", A). The first permission, question
  or plan card waiting shows its keys while the message box is empty: `design::key_hint`, 10.5px
  mono in a 4px-radius chip after a button's label, `primary_foreground` at 12% on a primary
  button, `background` on a secondary one, `muted` on a ghost. A question's options show 1 to 9
  in place of the radio or checkbox.
- **Deny with a reason** (QoL canvas, "Deny with a reason", A). Deny and Keep planning swap the
  card's buttons for one 32px row: a focused field, the primary "Deny and tell Claude" ("Tell
  Claude" on a plan) with its ↵, and a ghost × back to the choices; an xs muted line below says
  that empty just denies.
- **Message ticks** (QoL canvas, "Jump between your messages", B). One 8×2px tick per message of
  yours in the rows' right margin, 14px in and clear of the scrollbar, 14px apart and centred in
  the height; they close up when there isn't room, and at most 60 show. The current message's is
  14px and `accent`. Hovering shows a 230px popover card to its left with up to three lines of the
  message and its time.
- **File peek** (QoL canvas, "Open file paths in the canvas", C). At rest a path is plain inline
  code, a link a link, a tool row's path muted mono. Hovering one whose file exists turns it
  `accent_text` (inline code on `accent_soft`, a tool row's path underlined) and after 350ms
  shows a 420px popover below it: file icon, mono path, Open, attach, copy, then five lines
  around the one named, that one on `accent_soft`.
- **File list for `@`** (QoL canvas, "@ to mention files", B). The slash-command popup, 460px
  wide: groups under `text_xs` 600 muted headings, "Changed on this branch" first. A row is a
  muted file icon, the name in 500, its folder in `text_xs` muted, and the Git letter in mono at
  the right (M in `warning`, A and U in `success`). A picked file is an accent token reading
  `@name`; its text is the path.
- **Recovery card** (QoL canvas, "Retry and paused queue", B). A `card` row directly above the
  queued messages it's about, and only while some wait: what happened (semibold: "The turn
  failed", "Stopped", "Not sent yet" after a restart), how many wait in muted `text_xs`, then
  the buttons. **Retry turn** is primary with **Skip and send queue**
  secondary; without a turn to retry, **Send queue** is the primary. With nothing waiting there
  is no card: **Retry** (primary) sits at the right of the error notice.
- **Subagent chips** (subagents canvas, B). A wrapping row directly above the todos strip,
  one 28px pill per subagent of the running turn, and per background subagent still running;
  the row goes once the turn is over and none runs. Each pill has its status mark (an accent
  spinner while it runs, a `success`, `danger` or muted dot once done, failed or stopped), its
  name (its kind, or what it was asked when general-purpose) and, muted, its `m:ss` clock or
  its status in words; a background one adds a `bg` tag. Finished pills are ghost. A ghost
  **All in canvas** sits at the row's right. A pill opens its **peek**, a 380px popover above
  it: status, name, a model or kind tag and `clock · tokens`; the description; under a
  hairline its last three tool calls (name, then the summary in mono, the running one in
  `accent_text`); **Stop** (ghost, background subagents only) and **Inspect in canvas**. The
  clocks tick once a second, only while one runs. In the transcript an Agent or Task row whose
  subagent Girard is following has a ghost **Inspect** before its chevron.
- **Composer.** Chosen from five directions (variant E, quiet line + setup chip).
  - A `background` box with a 1px `border`, 11px corners and a 6px inset. It holds the
    attachment tray, if any, then one row: Attach (`+`, ghost), the text, which starts at one
    line and grows to 12, and Send, both buttons at the bottom of the row.
  - The placeholder says only who answers: "Ask Codex…", or "Answer or refine the plan…"
    while planning a ticket.
  - Slash-command tokens are mono `accent_text` on `accent_soft`.
  - A caption under the box holds the controls:
    - The **setup chip** (compact, ghost): the agent's picture or the harness's mark, then the
      agent's name or "Harness · Model", then the picked effort after a muted `·` (nothing for
      the model's default). One menu lists the agents, Custom (provider ▸ model ▸ harness) and,
      under an "Effort" label, Default and the model's levels. An agent preset that sets the
      effort disables those rows and says so in the label.
    - The **mode switch**: a `design::segmented` track with the harness's own modes, each an
      icon and its label, its description in the tooltip. Chosen Plan is a
      `design::accent_segment`. Planning a ticket disables the switch.
    - A faint key hint at the right, `text_xs`, keys in mono on `muted`: "/ commands · ⇧↵ new
      line"; while the agent works, "Esc Esc stops", or "↵ queues it · ⌘↵ sends it now" with a
      draft; and "Press Esc again to stop" for 1.2s after Esc. It truncates
      first; on narrow panes the switch then wraps under the chip.
  - **Plan mode tints the box:** a `brand.accent` border at 55% on `accent_soft` at 35%.
  - Todo progress and queued messages stay as their own rows above the box.
- **Dialogs.** Drag the title to move one. Drag its right edge, bottom edge or bottom-right
  corner to resize it, down to 320×160px and up to the window less its margin; the left edge
  stays put. Settings stretches its content to the new height. The
  size lasts until the dialog closes. Confirmations (below) stay put.
- **Settings.** A 960px dialog with a 220px sidebar left of the content.
  - The sidebar has a search box, then the sections in five groups separated by hairlines:
    Providers and Harnesses; MCP servers, Marketplace, Skills and Girard tools; Agents and
    Sandboxes; Analytics and Disk usage; General and Shortcuts. Its footer says "Changes save
    automatically."
  - Rows follow the main sidebar's: 32px, a 16px Lucide icon, `sidebar.accent.background` when
    selected. A trailing badge is a warning dot when no provider is connected, a danger dot
    when an MCP server needs attention, and otherwise a muted count.
  - Typing in the search box lists only the sections whose name or contents match. Enter opens
    the first match, Esc clears the search, and Cmd/Ctrl+F focuses the box.
  - The content opens with the section's name (`text_lg`, 600) and, where there is one, a status
    line such as "0 of 3 connected". Only the content scrolls.
  - Settings reopens on the section it last showed.
  - General shows the appearance as three 132×84 pictures of the app (System is half light,
    half dark); the chosen one has a 2px `ACCENT` outline. Notifications have a main switch
    and a checkbox per alert (finishes, needs input, fails), which grey out while it's off.
    App icon badge has a switch of its own under them, which notifications don't affect; the
    system draws the badge, so its color and corner aren't Girard's. It is left out where the
    system has no badges (Windows).
    The terminal font's sample looks like the terminal: a prompt in `accent_text`, then output.
  - Providers is one bordered list with a row per provider: a 28px icon tile, the name, a status
    dot and line (an error below it in `danger`), a chip per harness that can use it (the
    tooltip says when that's through the gateway), then the one next step as a gray button
    (Sign in, Retry, Cancel) and a `⋯` menu for the rest: show and reload models, sign out, edit,
    remove. "Add provider ▾" sits at the top right and its forms open under it, in a card with
    labels above fields and "Start from" chips. A missing keyring is one muted line below.
    Ollama is always listed: its row says Not installed (muted dot, Get Ollama and Check
    again) or Not running (`warning` dot, Check again) in muted text rather than failing.
  - While Ollama runs, its row opens onto its models (Hide models / Manage models toggles
    them): a `sidebar`-filled panel aligned with the row's text. "Installed", with what models
    use, free space and memory on the right, heads one bordered list on the background:
    downloads first (name, a blue status line with size, speed and time left, an accent
    `Progress` bar, Cancel; a failed one in `danger` with Retry and Dismiss), then a row per
    model with its mono name, parameters and quantization, capability and context chips, its
    size and a ghost trash button behind an irreversible `Confirm` naming the agents that use
    it. A model without tool calling is muted with a `warning` "No tools · not for agents".
    "Get more" follows: the search field (ollama.com, or a `name:tag` to pull) with filter
    toggles (Thinking, Vision, Fits in memory), then a bordered list with a row per model: mono
    name, capability chips and its description on one line, then a chip per tag with its size
    (installed in `success`, the picked one in the soft accent, too large for memory faded) and
    one action: Download (primary), its progress, or "Use in an agent".
  - Harnesses is a table of harnesses against provider kinds. A cell's Lucide mark says how the
    harness reaches the provider (circle-dot: signs in itself, arrow-up-right: directly,
    arrow-left-right: through the gateway, minus: not at all), with a tooltip. Columns of
    connected providers get a `success` dot, and their marks turn `success`. A missing
    harness says so in `warning` next to a copy-install-command button. A legend sits below,
    and the table scrolls sideways when the dialog is narrow.
  - MCP servers are grouped Needs attention, Running and Off, each with its count. A card has
    the transport icon, name and mono command or URL, then the one next step as a gray button
    (Sign in, Retry, Edit), the switch and a `⋯` menu. A card that needs you has a 50%-tinted
    border in `warning` or `danger` and a notice saying what to do; a server that asks for a
    wider sign-in says which tool needs it. A running card says "Connected" in `success`, and
    a mono `MCP <revision>` badge with a hairline border follows its name (tooltip: the
    stateless 2026-07-28 revision, or an older one that still works). Under it, a
    `design::segmented` switch of Tools, Skills and Prompts with their counts (only those it
    offers) picks what the card lists, with Tasks and Apps markers (12px icon and text) at
    the right for the extensions it speaks. Tools are mono chips (six, then "+n more" with
    the rest in a tooltip); skills and prompts a hairline-bordered list of the mono name in
    a 160px column and its description, and skills end with which harnesses read them.
    "Add server" opens the form at the top, which picks the transport from two described
    cards. A remote server's URL comes first: once it rests for 500ms Girard looks up its
    Server Card and asks it `server/discover` ("Looking for a server card…" with a spinner
    in the input). What it finds shows as a tile (36px letter icon, name, "Server card
    found" in `success`, the description and a mono facts line, Documentation) and fills in
    the name, OAuth ("From its server card") and the headers it asks for; nothing typed is
    overwritten. Without a card a muted line says to fill in the rest. With OAuth the
    primary button reads "Add and sign in".
  - Marketplace is one bordered list under the search, with rounded filter chips and their counts
    (All, Ready in a click, Local, Remote, Added; the chosen one is `foreground` on
    `background`). A row has the icon, the name with what adding it takes, one line of
    description (all of it, and the command, in the tooltip), a documentation link and a gray
    Add. The form opens under its row, and its "Add server" is the orange one.
  - Skills is a 200px list beside an editor. List rows are 32px with a 6px dot (`success` when
    on), the chosen one in `sidebar.accent.background`; "+" starts a new skill and the sync
    state sits below as a ghost button that opens the sync settings in the editor's place.
    The editor edits the chosen skill in place (name, On switch, `⋯` with open folder and
    delete, the description, the instructions); Revert and Save enable once something
    changed, "Unsaved changes" shows beside them, and picking another skill waits until
    they're saved or reverted. Delete asks inline, in a danger-tinted row.
  - Girard tools is a two-column grid of group cards: a 32px icon tile and the group switch,
    the name, two lines of description, how many tools are on, and "Choose tools…". That opens
    the group's tools as a full-width `sidebar.background` panel under its row (each with its
    own switch, plus Web Search's provider or the browser's status), and turns into "Done".
  - Agents follows Skills: a 200px list (20px icon, name, a pull-request mark on the agent that
    reviews tickets, the Code review picker under it) beside an editor with the icon (it opens the icon picker; there's no separate button) and
    name, Runs on, Isolation (with the sandbox image's status), then "What it may use": one
    line per allow-list (Girard tools, MCP servers, skills: what it allows and Change…) that
    opens to its checklist one at a time. Revert and Save follow Skills.
  - Sandboxes are cards (name, image status with its build controls, who uses it, Edit and
    `⋯` with an inline-confirmed delete) under "Add sandbox". The form keeps its long parts
    folded to a line each (What it can see, Network, Dockerfile by its FROM line), opened by
    Change…/Details/Edit…; the Image line shows the build with Cancel and its log. A new
    sandbox's form opens at the top with the Dockerfile open.
  - Shortcuts is a cheat sheet under the search: a bordered card per group (600 title, rows of
    `text_xs` muted action and outlined keycaps), in two columns balanced by row count.
  - Analytics leads with its chart. Its status line gives cost, tokens and tickets done for the
    range. Ghost toggles pick Cost, Tokens or Agent time, and 7d, 30d, 90d or All (weekly
    bars). The bars are 160px tall and stacked by project in `category_color` order, the
    most expensive project at the bottom, with a tooltip per bar and a legend below. Under
    it, two columns: Projects (ranked bar rows; a live one opens its project analytics, a
    removed one has a muted "removed" chip) and Most expensive tickets. Deleted tickets
    and chats count from the usage archive (`girard.db`).
  - A fourth toggle, Speed, shows token throughput instead. Its status line gives the median
    tok/s, the median wait for the first token and the responses timed in the range. A 160px
    line per model draws its daily (or weekly) median speed, in `category_color` order, for the
    six most used models with a day of three responses or more; a bar's tooltip lists them.
    Under it, "By provider and model" ranks every provider's model, fastest first, in 36px rows:
    the mono model id, the provider's mark and name, the median in mono with a strip of its
    p10–p90 spread and a median tick on one shared scale, the first-token wait, the responses,
    and the change from the same length of time before (in `warning` at 5% slower or more).
    Speed is output tokens over the time from a response's first streamed token to its end;
    Girard times each top-level response as it streams and keeps the samples in `girard.db`.
    Copilot CLI counts tokens only per turn, so its samples are whole turns. The directions
    are on a canvas (variant A · Analytics › Speed):
    https://claude.ai/artifact/83QPQZT7YHkMrXAk12bzE2
  - Disk usage has a 16px bar of the whole by category (Worktrees, Orphaned worktrees,
    Tickets & chats, CLI logs, Orphaned logs, and Other in gray) with a sized legend. Then a
    Suggested cleanups card on `accent_soft`, its rows on `background`, biggest first: the
    action, the projects it touches, the size, and one secondary button. Old chats pick 7d,
    30d or 90d. Last comes a bar row per project, its `⋯` holding that project's cleanups.
    Each cleanup asks once with an irreversible confirmation that lists what goes.
- **Ticket dialog.** The title and prompt are one borderless Markdown code editor (no line
  numbers): a required `# ` line is the title (bold peach), the rest is the prompt, and what's
  missing shows in `danger` under it. A new ticket starts as `# ` with the cursor after it. Under a hairline, a ghost **Attach** chip (paperclip) and a 1px divider lead the agent, effort and "Then <mode>" pickers, all ghost
  chips beside Cancel (ghost) and Add ticket/Save (primary, Cmd/Ctrl+Enter in its tooltip; the shortcut saves from anywhere in the form, the document included). No hint line follows.
  - **Attachments.** Files picked with Attach, pasted into the document or dropped anywhere on the form sit in a tray of small attachment cards between the document and the hairline: a picture shows its thumbnail and size in pixels, a file its icon and size in bytes, and each removes on hover. While files hover the form it shows the composer's overlay, a `brand.accent` border and "Drop to attach" in `accent_text` with a paperclip. A ticket card counts them after its metadata: `·`, a paperclip and the number (tooltip "3 attachments"). Pictures go to the agent with the first planning message; other files by path, copied into `~/.girard/ticket-files/<ticket>`.
- **Automation dialog.** The same document, the "# " line naming it (a new one starts as `# `). The chips are the project,
  the schedule (by its preset's name; "Custom cron…" shows a cron field above them) and an
  On/Paused switch, with Run now and Delete in `⋯`. The hint line gives the next runs.
- **Worktree setup dialog.** A numbered timeline (22px `muted` circles joined by a 1px
  `border` line): Copy files, Set up, a muted Bot line where the agent works, then Tear down.
  Each step is a code editor under a 500 title and a muted note; the scripts' steps have a ghost
  "Insert variable" menu that names what each `$GIRARD_…` holds. The repository-scripts switch
  sits under a hairline above Cancel and Save.
- **Project settings dialog.** 560px, opened from a project's menu. The 40px icon (a folder on
  a `muted` tile without one) and the name (`text_lg`, 600; renaming stays in place) head
  one scrolling page of sections (`text_sm` 600 titles over hairlines) whose rows are the
  settings popovers' and apply as they change: General (the
  folder in mono with Change… and Reveal; the icon is changed from the header), Repository and Sync (the board's two popovers'
  rows), and Worktree setup (a muted summary and Edit…, which opens that dialog over it).
  "Changes save automatically." closes it. Changing the folder is for a repository that moved:
  it must hold the tickets' commits, and waits while the project's agents or ticket
  operations run.
- **Icon picker.** Agents' and projects' icons are chosen by clicking the icon itself
  (`icon_picker::icon_trigger`): on hover a 2px `brand.accent` ring and an 18px pencil badge
  at its bottom right, and the tooltip "Change icon". An SVG or PNG dropped on it is the icon at
  once. Clicking opens a 344px popover under it: a refine input with a sparkle in
  `accent_text`, then a six-column grid of 46px tiles (9px corners, 24px images): the
  project's own icon files first (named like a logo, icon or favicon, found in its folder),
  twelve icons from the Iconify library that the model found keywords for, then three it drew.
  Rows still loading pulse as skeletons. The icon in use has a 2px `brand.accent` border on
  `accent_soft`. Each tile's tooltip names its source. A muted caption names the rows, and a
  toolbar under a hairline offers Choose file…, Draw more (`accent_text`) and, with an
  icon, Remove. A pick applies at once and the popover stays open: an agent's waits for
  Save, a project's saves. Without a provider, or an agent's name, a muted line says so in
  place of the AI rows. Suggestions are kept for the run, so opening it again asks nothing.
- **New Project dialog.** The name inside its path (the folder is a ghost button prefixing
  the input, and a bad or taken name shows in `danger` as you type). Where it lives is two
  cards, On GitHub (owner and visibility as ghost chips) or Only this computer; the chosen
  one has an accent border on `sidebar_accent`. Progress and errors sit left of Cancel and
  Create project.
- **Clone dialog.** A search with a magnifier (and an accounts chip inside it, with more than
  one account) over a bordered one-line list: name, lock and green Cloned marks, muted
  description, last push. The pick gets `sidebar_accent` and a 2px accent left border, and the
  list stays whole. "Clone into" is New Project's path field with the folder name editable;
  HTTPS, branch and history are ghost chips beside Cancel and Clone.
- **Confirmations.** One alert for every "are you sure?" (`confirm::Confirm`): no ✕ or drag
  title, the question in 600, then what it affects as `text_sm` muted lines with xsmall icons
  (counts rather than prose: "The worktree, with 3 uncommitted files"), "This can't be
  undone." in `danger` only when it can't, and Cancel (ghost) beside the red action. Enter
  confirms, Esc cancels.
  - **Quit Girard?** asks only when something is at stake, and names it: working agents
    (loader-circle), tickets being set up or merged (git-merge), files with unsaved edits
    (file-text). Four of a kind are named, longer lists end in "3 more working agents".
- **Image viewer.** A lightbox: a black 85% room filling the dialog, the picture centred with
  its name and n / count in white over the top left, and every tool in one `popover` pill at
  the bottom (‹ n/count ›, − % +, actual size, copy, open). Clicking off the picture closes it.
- **Naming in place.** Names are never asked for in a dialog. Renaming (F2 on a selected
  file) turns the row's label into an input outlined in the accent, red while the name can't
  be used, with a file's stem selected; New file and New folder add such a row at the top of
  their folder. Enter commits, clicking away commits, Esc cancels. No buttons, no hints; menu
  items that start it have no "…".
- **Settings popovers.** Labelled rows (a 96px muted `text_sm` label, then the control) that
  apply as they change: no Cancel or Save. Choices git already knows (remotes, branches) are
  outline pickers listing them, not text fields.
- **Context window.** A `text_2xl` 600 headline of tokens used, "of limit · % · model" muted
  beside it, one 10px stacked bar (category colors, the buffer in muted, free space as the
  `border` track), the legend, the harness's lists folded to one `muted` row each, and Compact
  now (outline) and Start fresh (ghost) when the harness has those commands.
- **Provider usage.** The limits first: each a `text_xs` line (500 name; muted "%, resets …"
  right) over its bar, accent until 75% then warning and danger at 90%. Under them, what the
  use is worth at API prices (or the plan's price) and any pay-as-you-go spend as muted lines
  with icons; their details live in the tooltip.
- **Popovers and menus.** `popover.background`, a 1px border, 11px corners and one soft shadow.
  A destructive item (Delete) comes last, after a separator: a trash icon and its label in
  `danger` (`design::danger_menu_item`), muted like any other while disabled.
- **Jump to latest.** While the reader is scrolled away from the newest message, a 32px round
  ↓ icon button floats at the bottom center of the transcript: `secondary` fill, an `input`
  border and one soft shadow, so it stands out over the text (the popover fill would vanish
  into the transcript's own background). It fades in and out.
- **Notices.** Tinted with the status color (8% fill, 50% border), with 7px corners.

## Iconography

Lucide stroke icons, from gpui-kit's `IconName`. They're `xsmall` in rows and `small` in
headers, and use `muted.foreground` unless they show status. The app logo
(`assets::app_logo`) is full color and is the only filled, multi-color mark.

## Motion

Motion is quiet and quick. It shows where something came from or went, and then stops. The
helpers are in [`crates/girard/src/motion.rs`](crates/girard/src/motion.rs). They're timed by
the theme's motion tokens: 120ms (`duration_fast`), 180ms (`duration_normal`) and 280ms
(`duration_slow`), on `easing_move`, with `easing_enter` for arrivals.

- **Panels slide.** The sidebar collapses to the rail and expands again over 180ms. The canvas
  slides in and out the same way.
  - A panel keeps its own width while it slides, clipped, so its contents don't rewrap.
  - Its place in the row changes once, not every frame. It takes its full width as it opens
    and gives it back once it has slid away. The main pane's surface shows in the gap, and
    the transcript lays out once per slide.
  - During a drag the edge follows the pointer exactly.
  - Letting go past the snap point slides the panel away from where it was dropped, still
    at 35% opacity.
- **Disclosures unfold.** These open to their height and fade in over 180ms, and the chevron
  turns as they do (`motion::Grow`, which lays its child out in place and clips it):
  - tool rows, Thinking and "Implementation requested";
  - the sidebar's Automations fold;
  - the todos strip;
  - a subagent chip's peek, which opens as other popovers do;
  - an All Boards lane, its gutter's details and its cells together;
  - the chips behind an All Boards cell's "+N more", which fold away again on "Show less".
- **The conversation slides.** A transcript row added while you watch (your message, a tool
  call, the first words of a reply, a card, the working row) opens to its height, so what's
  above glides up rather than jumping. It fades in while rising the last 12px, over 280ms.
  - A message you send from the composer rises 24px, as if from there, and scrolls the
    transcript to the end so you see it arrive. A queued message going out at a turn's end,
    or one from another session, arrives like any row and leaves you reading where you were.
  - The working row opens with the message that started the turn, so the two glide up as
    one.
  - While a reply or its thinking streams, its row eases to each new height over 180ms, so
    the conversation glides as the text grows rather than stepping a line at a time. It
    keeps gliding a moment after it stops, so the growth that came with its end eases in
    too.
- **Arrivals rise in.** These fade in while rising the last 4px, over 180ms:
  - a card's summary once it's decided;
  - a queued message;
  - a Kanban card that lands in a new column;
  - an All Boards chip that lands in a new stage.

  Rows read back from disk are just there.
- **Switches fade.**
  - A canvas tab fades in over 120ms when chosen.
  - All Boards fades in over 120ms when opened from elsewhere.
  - A Settings page fades in over 150ms.
  - The find bar and slash-command popup fade in as they open, as gpui-kit's menus and
    dialogs do.
- **Loading pulses.** A conversation still being read back shows a skeleton of one, which
  pulses (gpui-kit's `Skeleton`) until it's read.

Never animate:
- streaming text itself: it isn't faded in, though its row's growth glides;
- startup or first draw (a value's first state is just taken);
- hover, pressed and selected fills. A fade would rebuild the whole sidebar view each frame
  of every fade, where an instant `.hover()` style costs no rebuild;
- anything that repeats, except while the work it marks runs: the busy ring on Send (1.4s,
  ease-out), the spinners, the loading skeleton's pulse, and the highlight that sweeps the
  working row's label every 2s while the agent works. "Waiting for you" doesn't sweep. Like
  the transcript's spinner, the sweep steps with the session's clock (`design::stepped_shimmer`),
  so it costs no frames of its own.

Every other animation is one-shot. All of them snap when the system asks for reduced
motion (macOS, Windows, and the XDG portal on Linux).

Three GPUI traits shape this:
- **Cached views.** A `.cached(..)` view replays its last paint while its bounds hold, and a
  parent's opacity doesn't reach that replay. Fade over one with `motion::surface_fade`, an
  overlay in the surface color, rather than fading it.
- **Element state.** It goes once an element misses a frame, so a list row that scrolls away
  forgets it. Things that arrive keep their start time in the model.
- **Frames redraw ancestors.** An animation frame rebuilds its view and every view above it.
  Keep each one short, and keep what it builds per frame small. For example, an unfolding
  fold draws only its first rows until it settles. A view isolated in its own entity doesn't
  escape this, since its ancestors redraw with it. So whatever loops inside the transcript
  steps with the session's clock instead of asking for frames. The streaming glide asks for
  frames only while a row is still easing to its height.

## Accessibility

- Text meets 4.5:1 on its background in both modes. That's why orange text uses
  `accent_text`, and text on solid orange uses `on_accent`.
- Status is never shown by color alone: the spinner, ring and badge differ in shape and text too.
- Every icon-only button has a tooltip.

## Implementation

- [`assets/themes/girard.json`](crates/girard/assets/themes/girard.json) defines "Girard Light" and
  "Girard Dark": colors, `font.size` 15.4, `radius` 7, `radius.lg` 11, `shadow` false.
- [`src/design.rs`](crates/girard/src/design.rs):
  - `design::init` registers both themes and applies the saved appearance (System by default).
  - `follow_system_appearance` keeps it in step when the system appearance changes, unless Light or Dark is selected.
  - `brand(cx)` gives the orange tokens.
- Read colors from `cx.theme()` and `design::brand(cx)`. Never hard-code hex values in views.
  The one exception is `design::ACCENT` where no `cx` is at hand.

## Alignment and sizing implementation

- Sizes in code are units, pixels at 100% zoom. Import `crate::design::px` in every UI file: it zooms them
  and hides the toolkit's. Turn a measured `Pixels` into units with `design::units`, and a measured number
  back into `Pixels` with `gpui_kit::px`. A `const` can't be zoomed, so keep it an `f32`. The themes carry
  the zoomed font sizes and corners, so rems follow alone. A text view must go through `markdown.rs`, which
  has it lay out its text again after a zoom. Saved widths are units.
- `design.rs` owns control, sidebar, content-column, footer, and Kanban dimensions.
  `layout_px` scales fixed layout dimensions by 1.1 onto the 4px grid; never use it for
  hairlines, measured bounds, drag coordinates, or already-relative dimensions.
- GPUI component `small` / `xsmall` presets do not guarantee Girard's documented heights.
  Use the app button constructors, which set explicit heights and minimum widths.
- Footer artwork is a centered child with zero button padding so component icon presets
  cannot override its 20px size. Every icon-only control keeps its tooltip.
- The board toolbar's issue sync button shows its state in the cloud's shape, with no dot over
  it: `cloud-check` in `success` when synced, `cloud-alert` in `danger` when the last sync
  failed, a muted `cloud-sync` while one runs, and a muted `cloud-off` when the sync is off.
- Kanban columns are 272px wide, with equal-height headers and reserved action rows so
  the first cards align. Cards keep their natural content height: the status band, then the
  title (up to two lines) with the flag (when flagged) beside it, then the git
  line of a started ticket (`↑ahead ↓behind · +added −removed · N uncommitted · Conflicts with
  <target>`, `text_xs`, muted with diff colours and the conflict in warning, zero parts left
  out, details in its tooltip), then any state and error lines, then the meta row: who runs it
  (a compact picker in To Do, otherwise muted text; 160px at most, then truncated), the issue,
  the pull request as a small ghost button, and at the trailing edge the usage without its units
  (`412k · ~$1.84`, details in its tooltip) and `⋯`. The trailing part wraps to its own line when
  the row can't hold both. A Done ticket's delete doesn't ask: its worktree and branch went at
  merge, and its usage stays in the archive.
- Settings content heights are bounded by the viewport and scroll. Native window sizes,
  OS display scaling, palette, font family, and animation timing remain unchanged.
