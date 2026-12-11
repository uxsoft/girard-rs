# Girard for iOS

A SwiftUI app that controls a Girard desktop through the relay: what needs
you, live transcripts, replies, permission/question/plan cards, Stop, and the
Kanban board. The architecture, protocol and threat model are in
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
    Views/                 # Needs you, Projects, Session, Cards, Boards, Pairing, Settings
  GirardTests/             # model tests (Swift Testing) and the screenshot renderer
  GirardUITests/           # pairs with LoopbackHost and answers a card
  GirardNotify/            # Notification Service Extension: opens the sealed push
```

- **Targets:** iOS 18, Swift 6 with strict concurrency. No third-party
  dependencies: CryptoKit covers X25519, Ed25519, ChaCha20-Poly1305, SHA-256.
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
  <accept|view|decline|silent>` pairs with `LoopbackHost` instead of a
  relay; the UI tests use it. Its pairing link is `LoopbackHost().offerURI()`.

## Building

GirardKit's tests run on macOS without a simulator (Xcode 16 or later):

```sh
swift test --package-path apps/ios/GirardKit
```

CI runs them in the `GirardKit` workflow (`.github/workflows/ios-kit.yml`) on
pull requests that touch `apps/ios` or `crates/remote_protocol`, along with the
app's build and tests on a simulator. Locally:

```sh
brew install xcodegen
cd apps/ios && xcodegen
TEST_RUNNER_SNAPSHOT_DIR=/tmp/girard-screens \
  xcodebuild test -scheme Girard -destination 'platform=iOS Simulator,name=iPhone 17'
```

`ScreenshotTests` renders each designed screen in light and dark from the
fixtures and writes the PNGs to `SNAPSHOT_DIR` (and attaches them to the
results); nothing is compared against them. CI uploads them as the
`screenshots` artifact.

To build for your own device, put your bundle id and team in
`Config/Local.xcconfig` (not committed):

```
GIRARD_BUNDLE_ID = com.example.girard
DEVELOPMENT_TEAM = ABCDE12345
```
