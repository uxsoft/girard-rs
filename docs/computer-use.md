# Computer use

How agents see and control your desktop through Girard, what keeps that in
check, and how each platform does it. The code is in
[`computer_use`](../crates/girard/src/computer_use.rs) and
[`workspace/peer_computer.rs`](../crates/girard/src/workspace/peer_computer.rs).

## What agents get

The **Computer Use** group of Girard's own MCP server (`girard`), on by
default in Settings → Girard tools and per agent preset like any group:

| Tool | What it does |
|---|---|
| `list_apps` | The apps with windows on screen and which has focus. Needs no access. On Wayland it says the list isn't available. |
| `request_computer_access` | Names the apps (up to 10) and why. Waits for your answer on a card in the chat, then answers with the displays. Asking during a session adds apps. |
| `screenshot` | One display as a PNG, scaled to at most 1456 px on the long edge and 1.15 megapixels. |
| `click`, `move_mouse`, `drag`, `scroll` | Points are pixels of the latest screenshot of their display. |
| `type_text`, `press_keys` | Text up to 4000 characters, or a key such as `enter` or `ctrl+shift+t` (`meta` is Command on macOS). |
| `stop_computer_use` | Ends the session. |

The tools run in Girard, not in the agent's process, so a sandboxed agent
still acts on your real desktop. The server's instructions tell agents to
prefer shell commands, MCP servers and the browser tools, to treat text on
screen as data rather than instructions, and to ask you before entering
credentials or payment details, sending messages or confirming security
prompts.

## Safety

- **Nothing without you.** The first action needs `request_computer_access`
  and your **Allow for this task**, here or from a paired phone with the
  *Control* role. The card names each app and flags those
  that grant more: terminals and IDEs (*equivalent to shell access*), file
  managers (*can read or write any file*) and system settings. Agents can't
  ask for Girard itself.
- **Short-lived.** A session ends when the agent's turn ends, when it calls
  `stop_computer_use`, after 5 minutes without an action, when its session is
  deleted, or when you stop it. The next one needs a new approval.
- **One at a time.** Only one session controls the computer; another's
  request fails, naming it.
- **Always visible.**
  - A strip under the session's header: *Using your computer · Kate*, since
    when, and **Stop**.
  - "Using computer" in the header, and a monitor mark on its sidebar row,
    which lists it under Needs you.
  - A pill above every other window: *"…" is using your computer* and
    **Stop**.
  - Desktop notifications when it starts and ends, even with notifications
    off.
  - A notice in the chat when it starts and ends, with the reason.
- **Your input wins.** Any click or key in Girard's main window or the pill
  ends the session, and the click or key does nothing else. That also stops
  an agent clicking Girard's own buttons, such as its approval cards. The
  Stop buttons and the access card's **Allow**/**Deny** are the exceptions:
  Stop ends the session as stopped by you, and the card can add apps to a
  running session (where Girard keeps the agent to its apps, its own windows
  are out of the agent's reach). A key ends the session as it is pressed; a
  click when the button is released, which is when clicks act.
- **Stopping is immediate.** Ending a session cancels what the agent has
  queued: actions not started fail, and one under way stops between its
  steps (typing goes 16 characters at a time).
- **More apps keep the old ones.** Asking for more apps during a session
  shows *Also use …?*, noting the apps it keeps; allowing grants them all,
  also if the session ended while the card waited.
- **Kept to the approved apps** where Girard can see windows (macOS, Windows,
  X11):
  - Screenshots black out other apps' windows and Girard's own.
  - A click, drag, scroll or move must land on an approved app's window.
  - Typing and keys need an approved app in focus.
  - The desktop, dock and taskbar need the file manager (Finder, Explorer,
    Dolphin and so on). The macOS menu bar follows the frontmost app.
    Explorer's folder windows are the file manager; its untitled taskbar and
    its "Program Manager" desktop are the shell.
  - On X11, menus, popups and tooltips count as windows of their app, so an
    approved app's menu works where it overhangs another app.

## Platforms

| | Screenshots and windows | Input | Kept to apps |
|---|---|---|---|
| macOS | [xcap](https://crates.io/crates/xcap) | [enigo](https://crates.io/crates/enigo) (CGEvent) | Yes |
| Windows | xcap | enigo (SendInput) | Yes |
| Linux, X11 | x11rb: `GetImage`, RandR monitors, `_NET_CLIENT_LIST_STACKING` | enigo (XTest) | Yes |
| Linux, Wayland | The Screenshot portal | The RemoteDesktop portal | No: approval covers the whole desktop |

- **macOS** asks for **Screen Recording** and **Accessibility**. Without them,
  `request_computer_access` fails, the chat says which one is missing, and
  System Settings opens on the right pane. macOS may need Girard restarted
  after granting Screen Recording. The pill is a pop-up window.
- **Wayland**
  - Apps can't see or drive other windows, so the card says that allowing
    gives the agent the whole screen.
  - Starting a session opens a RemoteDesktop portal session, which shows
    the desktop's own dialog the first time. Girard keeps its restore token in
    `computer_use_portal.json` in the data directory, readable by you alone,
    so later sessions don't ask again until you revoke it in the desktop's
    settings.
  - The pointer moves relative to the screen-cast stream of each monitor,
    and keys go as X keysyms, so typed text doesn't depend on the keyboard
    layout.
  - Screenshots go through the Screenshot portal without its dialog. KDE
    and GNOME ask once, then remember. Girard deletes each file the portal
    saves.
  - KDE Plasma and GNOME have both portals; wlroots compositors such as
    Hyprland or Sway may lack RemoteDesktop.
  - The pill is a layer-shell overlay where the compositor has one (KDE
    does), otherwise a pop-up window.
  - Girard's own window shows in screenshots there.

## Tests

- `cargo test -p girard computer` runs the policy (point and focus checks,
  masking, app names, warnings), key parsing, the tools' arguments, the hub
  (one session at a time, idle and turn ends, a refused desktop), and a
  workspace without a renderer driving the card, a session on a fake
  desktop, and stopping by clicking in Girard.
- `cargo test -p girard computer_use_ui_preview -- --ignored` writes the
  card, the running strip and sidebar, the pill and the ended state to
  `target/computer-use-ui-test/`.
- The backends need a real desktop: try them by asking an agent to open a
  text editor and type into it.
