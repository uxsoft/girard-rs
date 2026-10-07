# Wisp design language

Wisp is a calm, dense, light-first desktop app for running coding agents. The look is modeled
on the ChatGPT desktop app: neutral surfaces, quiet chrome, and the conversation in the middle.
Orange is the only brand color, and it means "live" or "do this".

Mockups:
- [`docs/design/wisp-main.html`](docs/design/wisp-main.html): the main screen in light and dark (toggle at the bottom right).
- [`docs/design/wisp-buttons.html`](docs/design/wisp-buttons.html): every button variant and state.

They're standalone HTML, with tokens as CSS variables matching this document, so edit them directly
to iterate. Earlier rounds and the rejected directions are on the design canvas:
https://claude.ai/artifact/9EVxJpXJ9sbyz1Nct5vBx3

## Principles

1. **Flat.** No gradients, inner highlights, bevels or drop shadows on controls. Depth comes
   from fills and 1px hairlines. Only floating layers (popovers, menus, dialogs) cast a shadow.
2. **Dense, not cramped.** 14px base text, 28px rows and buttons, 4px spacing grid. Fit a lot
   on screen and keep the rhythm regular.
3. **Neutral first, orange with intent.** Surfaces are grays. Orange marks what is live (a
   running session, a card waiting for you, the send button) or the one main action in a group.
   If everything is orange, nothing is.
4. **Quiet chrome.** Secondary actions are gray fills or plain text. Borders are hairlines.
   The transcript gets the contrast.
5. **Light and dark are equals.** Every token has both values, and the app follows the system
   appearance live by default. A saved Light or Dark choice overrides it.

## Color

The palette lives in [`crates/zedpilot/assets/themes/wisp.json`](crates/zedpilot/assets/themes/wisp.json)
(gpui-component theme keys). The brand orange tokens, which the theme has no slots for, are in
[`crates/zedpilot/src/design.rs`](crates/zedpilot/src/design.rs) (`design::brand(cx)`).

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

| Token | Light | Dark | Use |
|---|---|---|---|
| `ACCENT` / `brand.accent` | `#FFA500` | `#FFA500` | CSS `orange`. Live status: spinners, the "needs you" ring, usage bars, the send button, focus ring, selection |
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

Diff colors follow success and danger: `+n` in success, `−n` in danger.

## Typography

- **UI typeface: [Figtree](https://fonts.google.com/specimen/Figtree)** (400/500/600, SIL OFL).
  It's decided and used in the mockups, but not implemented yet: the app still uses the system
  UI font until Figtree is bundled and registered (`cx.text_system().add_fonts` plus
  `font.family` in the theme).
- **Code, paths, commands, tokens:** the platform mono font. The mockups use Geist Mono as a
  stand-in.
- **Base size:** 14px (`font.size`), so `text_sm` ≈ 12.25px and `text_xs` ≈ 10.5px.
  - Prose and messages: `text_sm`.
  - Metadata, tool rows, badges and buttons: `text_xs`.
- **Weights:**
  - 400 for body text.
  - 500 for labels and the active row.
  - 600 for titles and badge text.
  - Never use bold for whole paragraphs.
- Titles stay small (14–15px, 600). Hierarchy comes from weight and color, not size.

## Shape, spacing and elevation

- **Radii:**
  - `radius` 6px: buttons, rows, inputs, tool rows.
  - 8px: queued-message cards.
  - `radius.lg` 10px: cards, user bubble, composer, popovers.
  - Pills and circles only for status dots.
- **Spacing:** 4px grid.
  - Sidebar rows and buttons are 28px high.
  - Card padding is 12px. The transcript column is at most 860px wide.
  - Gaps: 4px between consecutive tool rows, 16px around prose and cards, 32px before a user message.
- **Elevation:** none on controls (`shadow: false` in the theme). Hairline borders separate panes.
  Popovers and menus get a single soft shadow.

## Buttons

All buttons are flat fills with no border, highlight or shadow. Height is 28px (`small`) or
24px (`xsmall`), with 6px corners. Use the gpui-component variants; the theme gives them these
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
- **Send button** (`SendButton`): a 28px square, solid `brand.accent` with an `on_accent`
  arrow, for both Send and Queue. While busy with an empty composer it becomes Stop: a
  `secondary` gray fill with a square. A rounded ring in `brand.accent` ripples out while
  the agent works.

## Components

- **Sidebar.**
  - 256px wide, sentence-case section labels, and a 56px footer.
  - Active model provider quota sits above the footer; full usage stays available from provider buttons.
  - The theme toggle sits immediately left of Settings. Settings → General offers System, Light, and Dark.
  - Rows: `sidebar.background`, 28px rows, 6px corners. The selected row uses
    `sidebar.accent.background`, and hover uses the same at 50%.
  - Status sits left of the title:
    - working: orange spinner
    - needs you: 7px orange ring, plus a **Review** badge (`accent_soft` / `accent_text`)
      in place of the age
    - error: danger dot
    - idle: nothing
- **Header.** Session title (600) and path (muted), with hairline separation only.
- **User message.** Right-aligned `muted.background` bubble with 10px corners and no border.
- **Assistant message.** Plain prose with no container.
- **Tool rows.** Borderless 6px-radius rows: status icon, tool name (600), and a mono
  summary in muted text. `muted.background` on hover. Expanded details use mono blocks on
  `muted.background`.
- **Cards** (permission, plan, question).
  - A `background` fill with a 1px border, 10px corners and 12px padding.
  - The border is `ACCENT` at 55% while the card waits for the user, and `border` once decided.
  - The header is a 22px icon tile (`accent_soft` fill, `accent_text` icon) plus a 600 title.
- **Question options.** 1px `border` rows. A selected option gets an `ACCENT` border, an
  `accent_soft` fill and an `accent_text` indicator.
- **Queued messages.** `muted.background` blocks with 8px corners above the composer.
  Steer is primary; Edit and Cancel are ghost.
- **Composer.**
  - A `background` box with a 1px `border` and 10px corners.
  - Slash-command tokens are mono `accent_text` on `accent_soft`.
  - Pickers are ghost buttons, and Send sits at the right.
- **Popovers and menus.** `popover.background`, a 1px border, 10px corners and one soft shadow.
- **Notices.** Tinted with the status color (8% fill, 50% border), with 6px corners.

## Iconography

Lucide stroke icons, from gpui-kit's `IconName`. They're `xsmall` in rows and `small` in
headers, and use `muted.foreground` unless they show status. The app logo
(`assets::app_logo`) is full color and is the only filled, multi-color mark.

## Motion

Keep it minimal: hover and active fills change instantly, the busy ring on Send pulses
(1.4s, ease-out), and spinners mark running work. Nothing slides or bounces.

## Accessibility

- Text meets 4.5:1 on its background in both modes. That's why orange text uses
  `accent_text`, and text on solid orange uses `on_accent`.
- Status is never shown by color alone: the spinner, ring and badge differ in shape and text too.
- Every icon-only button has a tooltip.

## Implementation

- [`assets/themes/wisp.json`](crates/zedpilot/assets/themes/wisp.json) defines "Wisp Light" and
  "Wisp Dark": colors, `font.size` 14, `radius` 6, `radius.lg` 10, `shadow` false.
- [`src/design.rs`](crates/zedpilot/src/design.rs):
  - `design::init` registers both themes and applies the saved appearance (System by default).
  - `follow_system_appearance` keeps it in step when the system appearance changes, unless Light or Dark is selected.
  - `brand(cx)` gives the orange tokens.
- Read colors from `cx.theme()` and `design::brand(cx)`. Never hard-code hex values in views.
  The one exception is `design::ACCENT` where no `cx` is at hand.
