# Girard for iOS

A SwiftUI app that controls a Girard desktop through the relay: what needs
you, live transcripts, replies, permission/question/plan cards, Stop, and the
Kanban board. The architecture, protocol and threat model are in
[`docs/remote-control.md`](../../docs/remote-control.md); the screens are on
the design canvases linked from [`DESIGN.md`](../../DESIGN.md).

`GirardKit`, the package with everything that isn't UI, is built and tested. The app, its
extension and the Xcode project are next; this is the layout the iOS tickets fill in.

## Layout

```
apps/ios/
  project.yml              # XcodeGen spec; the .xcodeproj is generated, not committed
  GirardKit/               # SwiftPM package, no UI, tested on macOS and the simulator
    Package.swift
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
      Keychain.swift       # keys and paired hosts, AfterFirstUnlockThisDeviceOnly, app group
    Tests/GirardKitTests/  # replays ../../crates/remote_protocol/testdata/*.json
  Girard/                  # the app target (SwiftUI)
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

## Building

GirardKit's tests run on macOS without a simulator (Xcode 16 or later):

```sh
swift test --package-path apps/ios/GirardKit
```

CI runs them in the `GirardKit` workflow (`.github/workflows/ios-kit.yml`) on
pull requests that touch `apps/ios` or `crates/remote_protocol`. Once the app project exists:

```sh
brew install xcodegen
cd apps/ios && xcodegen
xcodebuild test -scheme Girard -destination 'platform=iOS Simulator,name=iPhone 17'
```
