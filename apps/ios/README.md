# Girard for iOS

A SwiftUI app that controls a Girard desktop through the relay: what needs
you, live transcripts, replies with pictures, permission/question/plan and
code review cards, a session's model and mode, Stop, and the Kanban board,
where tickets can be added, read, edited and deleted. The architecture, protocol and threat model are in
[`docs/remote-control.md`](../../docs/remote-control.md); the screens are on
the design canvases linked from [`DESIGN.md`](../../DESIGN.md).

`GirardKit` holds everything that isn't UI. The app covers "monitor and
respond": pairing, Needs you, projects and sessions, live transcripts,
replies and Stop, the permission, question and plan cards, and each
project's Kanban board. Its Notification Service Extension (`GirardNotify`)
turns the relay's sealed pushes into what they say.

The Boards tab shows one project's board at a time (a switcher lists every
project on every computer), a column at a time: swipe or pick a stage chip,
pull to refresh. It reads `tickets.list` and follows `ticket_changed`,
reading the board again shortly after each change since an event's
`can_move_to` may lag. A card's ⋯ offers exactly `can_move_to`; moves that
skip code review are red and confirmed, and a refused move shows the
computer's reason. Devices that can only watch get no ⋯.

Since protocol 1.4:

- **New ticket.** ＋ in the board's header opens a sheet: title, description,
  up to 4 pictures, Backlog or To Do (the shown column when it's one of
  those). A ticket meant for To Do that stayed in Backlog says why.
- **Ticket details.** A ticket without a session opens its details
  (`ticket.get`): description, pictures fetched one by one
  (`ticket.attachment`), Edit while it hasn't started, Move to…, and Delete
  with what it removes, disabled with the computer's reason when it can't.
  A session's ⋯ has "Ticket details" too.
- **Code review.** A review in the transcript, or in Needs you, opens a
  checklist: check or uncheck, reword, add findings, then Send the checked
  ones to the agent or Dismiss.
- **Model and mode.** A session's ⋯ lists the models and modes
  `session.options` offers, checked, and disabled with the reason when the
  computer keeps them fixed.
- **Pictures.** The composer's camera button takes a photo or picks up to 4
  from the library; `PhotoPrep` downsizes each to 2000 px as JPEG so they
  stay well under the message limit.
- **Orchestrator.** A project with an Orchestrator session has a pill on its
  row in Projects that opens it.

Since protocol 1.6 (＋ and the new cards need a computer with it):

- **Approve · Auto.** A plan's main button approves it into the mode it
  names: Auto when the computer offers it, else the computer's own first
  choice. The menu beside it holds the other modes.
- **New project.** ＋ in Projects opens New (a name, and a private or public
  GitHub repository or none) and Clone (a searchable list of an account's
  repositories). Progress shows with Cancel, then the project opens.
- **Forms.** An MCP server's question opens as a form with its fields,
  defaults and choices. A link shows its whole address first and opens only
  `http(s)`.
- **Computer use and MCP servers.** An agent's request shows everything the
  desktop's card does, with Allow and Deny. What needs a secret or a sign-in
  can only be denied here and says why.
- **Buttons in the transcript.** Retry a failed setup, container or turn, or
  get a conversation that grew too long going again; starting a new one asks
  first.

Since protocol 1.7 (with an older computer these don't show):

- **Changes.** A strip over the composer sums up what the session changed.
  It opens a sheet over the chat with a chip per file and the shown file's
  lines, numbered and signed. An edit's row opens the same sheet for that
  edit. The strip reads again when a turn ends, and at most every 2 seconds
  while the agent edits (`ChangesModel`).
- **Edit permissions** show those lines in the card, with the answers pinned
  under them. When they can't be read, the card names the files.
- **Tasks.** A ring in the title bar counts the agent's task list and opens
  it. Session rows and ticket cards show the ring and the current step.
- **Autopilot.** The pill by the project's name says Manual or the current
  step. Its sheet has the switch, the ticket's steps with times, and the
  queue.
- **Who works on it.** New and Edit ticket have one pill for the agent or a
  custom model. Its sheet also sets the mode used after the plan is approved.

Since protocol 1.8 (with an older computer the folder button doesn't show and
file names are plain text):

- **Files.** The folder button in a session's title bar opens its folder over
  the chat: search by name, folders, and files marked New or Changed
  (`FilesModel`). Git-ignored files aren't there. Only watching is enough.
- **Previews.** Markdown is laid out, HTML, SVG and PDF open in WebKit,
  pictures zoom, and other text has line numbers. An HTML page loads its own
  styles, scripts and pictures through `girard-file:` addresses, which
  `WebPreview` answers with `file.read`. Share hands a copy to another app. The
  preview follows the agent's edits.
- **File names in a chat** are links that open the preview at their line
  (`FileRef`, the desktop's rules). The row of a tool that read a file opens
  it; hold the row for the output.
- **Local servers** (*Control* only). The servers a session runs, or any port
  you enter, open as a page. `ServerModel` listens on the phone's loopback
  interface, on the same port number when it is free, and carries each
  connection through a tunnel, so forms and live reload work. The port is open
  only while the page is on screen and Girard is in front.

**Markdown** is parsed by Apple's `swift-markdown` into `MarkdownBlock`s. A chat
cuts tables of more than 5 rows, or with columns that don't fit, and code of
more than 4 lines, with Open for the whole of it. Plans, tickets and documents
show everything. Pictures from the web are links, so reading a reply contacts no
server.

## Layout

```
apps/ios/
  project.yml              # XcodeGen spec; the .xcodeproj is generated, not committed
  Config/Base.xcconfig     # bundle id (cz.uxsoft.girard), team, version
  GirardKit/               # SwiftPM package, no UI, tested on macOS and the simulator
    Sources/GirardKit/
      Keys.swift           # Noise (X25519) and relay (Ed25519) keys, host and device ids
      Noise/               # Noise_IKpsk2 and Noise_KK, 25519/ChaChaPoly/SHA256, CryptoKit only
      Protocol/            # Codable types mirroring remote_protocol::rpc and ::relay
      RelayAuth.swift      # remote_protocol::relay::auth_message, host frames
      Framing.swift        # remote_protocol::framing
      Pairing.swift        # girard-pair: URIs, token hash, confirmation code
      Push.swift           # opens sealed pushes (used by the extension)
      RelayClient.swift    # URLSessionWebSocketTask, challenge auth, reconnects
      HostConnection.swift # one Noise session to a host, requests, subscriptions
      HostConnecting.swift # what the app needs from a connection, so tests can fake it
      Keychain.swift       # keys and paired hosts, AfterFirstUnlockThisDeviceOnly, app group
    Sources/GirardKitTesting/
      FakeHostConnection.swift # a scripted connection for view-model tests
      LoopbackHost.swift   # an in-memory desktop: pairs, serves fixtures, answers cards
      Fixtures.swift       # the design canvas's computer, projects, sessions and cards
    Tests/GirardKitTests/  # replays ../../crates/remote_protocol/testdata/*.json
  Girard/                  # the app target (SwiftUI)
    App/                   # entry point, root view and tabs, live dependencies
    Models/                # no SwiftUI: computers, transcripts, cards, pairing, lock, settings
    Design/                # the canvas's colour tokens and shared components
    Views/                 # Needs you, Projects, Session, Files, Cards, Boards, Pairing, Settings
  GirardTests/             # model tests (Swift Testing) and the screenshot renderer
  GirardUITests/           # pairs with LoopbackHost and answers a card
  GirardNotify/            # Notification Service Extension: opens the sealed push
```

- **Targets:** iOS 18, Swift 6 with strict concurrency. The only package
  is Apple's `swift-markdown`, pinned; CryptoKit covers X25519, Ed25519, ChaCha20-Poly1305, SHA-256.
- **One protocol, pinned twice.** The Rust crate `remote_protocol` is the
  source of truth. Its JSON schema (`crates/remote_protocol/schema/`) and
  test vectors (`crates/remote_protocol/testdata/`) are what the Swift code
  must match byte for byte: handshakes from fixed keys and ephemerals,
  transport ciphertexts, pairing URIs and codes, relay signatures, sealed
  pushes, and every message decoding and re-encoding to the same JSON. The
  tests read those files from the repository rather than copies, so a
  protocol change that breaks Swift fails its tests.
- **Shared keychain.** The app and the extension share an app group and a
  keychain access group, so the extension can read the per-host push key.
- **Forward compatibility.** Decoders ignore unknown fields and map unknown
  enum values to `.unknown`, as the Rust types do.
- **What the tests can't pin.** CryptoKit's Ed25519 signatures are
  randomized, so `relay_auth.json`'s signatures are checked by verifying them
  and our own, with the signed bytes matched exactly. `swift test` has no
  keychain entitlement, so the keychain logic runs on `InMemorySecretStore`
  and `KeychainStore`'s queries are checked as built.

## The app

- **Computers.** Every paired computer connects while the app is in the
  foreground and disconnects in the background; Needs you merges what
  waits on all of them. A computer that can't be reached is retried with
  backoff and shown as offline.
- **Roles.** A device paired to *only watch* gets no composer, and its
  card sheets are read-only.
- **Device name.** Editable on the confirm-code screen while the desktop
  approves; a name changed after the `pair` message went out is sent with
  `device.rename` once connected, and Settings can rename it later.
- **Face ID.** When on, the app locks at launch and when it comes back
  after Settings › Lock (immediately, or after 1, 5 or 15 minutes; 5 by
  default, immediately for a lock turned on before the delay existed) in
  the background, timed on a clock that changing the date can't move, and
  every card answer asks again. While it's on, the app and its sheets are
  covered as it leaves the front (inactive or background), except while
  Girard's own Face ID or permission prompt is up, so the app switcher's
  snapshot shows nothing.
- **Notifications.** Turning on "Notify when something needs me" asks iOS,
  registers with APNs, and sends the hex token to every computer with
  `device.set_push` (with `finished` for "Notify when a turn finishes"),
  again on each connect; turning it off, or forgetting a computer, sends
  `apns_token: null`. `GirardNotify` tries each paired computer's push key
  on `g` (`Push.open(hosts:g:)`) and shows the session's title, "project ·
  kind" and the text, threaded by session; a push no key opens stays
  "Something needs you". Each kind has its own category; a permission
  without a request id (an older computer) gets one with no actions. A
  permission has Allow and Deny, which need the phone unlocked: with Girard's lock off
  they answer in the background over a short connection (`card.respond`,
  by the push's `request_id`); with it on they open Girard, which asks for
  Face ID first (joining the lock screen's ask). The two kinds have their
  own identifiers, so a background action tapped after the lock went on
  asks the user to open Girard instead of answering. A switch that's on
  while iOS doesn't allow alerts goes off at launch and on each return. A tap opens the session in Needs you with its card. Set
  `GIRARD_APS_ENVIRONMENT` (`development` by default) to match the relay's
  APNs host.
- **Test host.** A debug build launched with `-girard-test-host
  <accept|edit|view|decline|silent>` pairs with `LoopbackHost` instead of a
  relay; the UI tests use it. Its pairing link is `LoopbackHost().offerURI()`.

## Building

You need a Mac with Xcode 26, which CI and TestFlight builds use, and [XcodeGen](https://github.com/yonaskolb/XcodeGen).
The `.xcodeproj` is generated from `project.yml` and isn't committed.

```sh
brew install xcodegen
# GirardKit's tests, on macOS without a simulator
swift test --package-path apps/ios/GirardKit
# the app's unit, screenshot and UI tests on a simulator
cd apps/ios && xcodegen
TEST_RUNNER_SNAPSHOT_DIR=/tmp/girard-screens \
  xcodebuild test -scheme Girard -destination 'platform=iOS Simulator,name=iPhone 17'
```

Open `Girard.xcodeproj` to run it on a simulator. Run `xcodegen` again after adding files
or changing `project.yml`.

`ScreenshotTests` renders each designed screen in light and dark from the
fixtures and writes the PNGs to `SNAPSHOT_DIR` (and attaches them to the
results); nothing is compared against them.

## CI

`.github/workflows/ios.yml` runs on every pull request that touches `apps/ios` or
`crates/remote_protocol`, and by hand from the Actions tab:

- **`ios-kit`**: `swift test` on GirardKit. Its tests replay `crates/remote_protocol/testdata`
  from the repository, so a protocol change that breaks Swift fails here.
- **`protocol`**: `cargo test -p remote_protocol`. The golden tests check that the vectors
  match the Rust code. `tests/swift_coverage.rs` is the guard on the Swift side. It fails in
  these cases, and also runs in `mise run test` on Linux:
  - No GirardKit test loads a vector file, with `Vectors.load("name.json")` or as a
    parameterized test's argument. Comments don't count.
  - The tests stop reading from `testdata`.
  - `ios.yml` stops running `swift test` on protocol pull requests, including when that
    job gets an `if:` or `needs:` that could skip it.
- **`ios-app`**: `xcodegen`, then `xcodebuild test` on an iPhone simulator, and a Release
  build. It uses the same `macos-26` image, and so the same Xcode, as TestFlight uploads. The screenshots are uploaded as the `screenshots` artifact, and the result bundle
  as well when the job fails.

The Rust-wide checks are in `check.yml` (every platform, clippy, the relay image), which
still runs only by hand.

## TestFlight

`.github/workflows/testflight.yml` archives the app, signs it, and uploads it to
TestFlight:

- **When it runs.** Every release reaches it. A `v*` tag pushed by hand (after
  `mise run release x.y.z`) starts it, and `bump.yml` dispatches it on each patch release,
  since tags pushed with the workflow token don't trigger workflows. To upload any other ref,
  run it by hand with `gh workflow run testflight.yml --ref <ref>`.
- **Version and build.** The version is the workspace's (`scripts/version.sh`, which
  `scripts/release.sh` also writes into `Config/Base.xcconfig`). The build number is the
  run's Unix time, so it keeps growing across re-runs and if the workflow is renamed.
- **Missing secrets.** A release without the secrets below skips the upload with a notice,
  checked on Linux so it costs no macOS minutes. A run started by hand fails instead.
- **Push environment.** The archive is built with `GIRARD_APS_ENVIRONMENT=production`.
- **Signing.** The archive is signed ad hoc, and the export signs it for distribution with
  Apple's cloud-managed certificate (`-allowProvisioningUpdates` with an App Store Connect API
  key). No certificates or profiles are kept in the repository, and no development certificate
  is made: a fresh runner would make another each time, until Apple refuses more ("maximum
  number of certificates"). Before uploading, the workflow checks that the app and
  `GirardNotify` have their app group and keychain group, and the app production push.
- **Old certificates.** Earlier runs left surplus "Apple Development" certificates behind. Revoke
  the ones CI made once in the developer portal if a run still hits the limit.
- **No runner.** GitHub sometimes never assigns a macOS runner. `testflight-retry.yml` then
  runs the failed job again, up to 3 attempts in all. Builds that failed for real aren't retried.
- **Secrets.** These are the same key the macOS release notarizes with:

  | Secret | |
  |---|---|
  | `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | the App Store Connect API key (Users and Access › Integrations). It needs the **Admin** role, so Xcode can create the distribution certificate and profiles. |
  | `APPLE_API_KEY_P8_BASE64` | its `AuthKey_<id>.p8`, base64-encoded |
  | `APPLE_TEAM_ID` | the team id (Membership details) |

Set these up once in the developer portal and App Store Connect:

1. **Identifiers.** Register the App ID `cz.uxsoft.girard` with Push Notifications and App
   Groups, and the App ID `cz.uxsoft.girard.notify` with App Groups. Assign both to the app
   group `group.cz.uxsoft.girard`.
2. **App record.** In App Store Connect, create an app for the bundle id `cz.uxsoft.girard`.
   It's listed as "Girard by uxsoft", because "Girard" is taken on the App Store. The home
   screen still shows "Girard".
3. **Testers.** In TestFlight, the internal group "Team" has automatic distribution on, so
   every upload reaches its testers in the TestFlight app.

Uploads, and the API key itself, fail with `REQUIRED_AGREEMENTS_MISSING_OR_EXPIRED` while
Apple has an updated Developer Program License Agreement waiting. The account holder
accepts it on developer.apple.com › Account.

## Your own build

When you self-host the relay, you can also build and sign the app under your own Apple
developer account:

1. **Bundle id and team.** Put them in `Config/Local.xcconfig` (not committed):

   ```
   GIRARD_BUNDLE_ID = com.example.girard
   DEVELOPMENT_TEAM = ABCDE12345
   ```

   The notification extension is `<bundle id>.notify`, and the shared app group is
   `group.<bundle id>`.
2. **Identifiers.** Register the App IDs with the same capabilities as above, or let Xcode
   do it. Signing is automatic, so with your account added in Xcode's settings, running on a
   device registers what's missing.
3. **APNs environment.** `GIRARD_APS_ENVIRONMENT` is `development` for builds run from
   Xcode. Use `production` for archives you distribute through TestFlight or ad hoc.

### Push notifications and `RELAY_APNS_MODE`

APNs only accepts pushes for an app signed with the token key (`.p8`) of the team that
signs it, sent with the app's bundle id as the topic. So the relay that talks to APNs has
to hold the key of the team that built the app on the phone. The full setup is in
[`docs/remote-control.md`](../../docs/remote-control.md) (Push notifications, and the
relay's Settings).

- **Your own build:** `RELAY_APNS_MODE=direct`.
  - Create an APNs key in your team (Certificates, Identifiers & Profiles › Keys, with Apple
    Push Notifications service).
  - Mount the key as a file and set `RELAY_APNS_KEY_FILE`, `RELAY_APNS_KEY_ID`,
    `RELAY_APNS_TEAM_ID`, and `RELAY_APNS_TOPIC` (your `GIRARD_BUNDLE_ID`).
  - Builds run from Xcode register with the sandbox, so pair them with
    `RELAY_APNS_SANDBOX=1`. TestFlight and App Store builds use production.
- **The App Store or TestFlight build:** `RELAY_APNS_MODE=forward`.
  - Your relay can't hold the publisher's key, so it passes each still-sealed push to the
    publisher's push service: set `RELAY_APNS_FORWARD_URL` (its `…/v1/push`) and
    `RELAY_APNS_FORWARD_SECRET`.
  - That service is a relay in `direct` mode with the publisher's key and
    `RELAY_PUSH_SECRET`.
  - The forwarder never sees what a push says: only the phone's push key opens it.
