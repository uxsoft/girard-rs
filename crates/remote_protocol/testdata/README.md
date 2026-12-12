# Test vectors

What other implementations of the remote-control protocol must match byte for byte. They're
written from the code by `cargo run -p remote_protocol --bin gen_vectors`, never by hand.

| File | What it pins |
|---|---|
| `noise_pair.json` | the pairing handshake (Noise_IKpsk2) from fixed keys and ephemerals |
| `noise_session.json` | the session handshake (Noise_KK) and transport ciphertexts |
| `framing.json` | `remote_protocol::framing` |
| `pairing.json` | `girard-pair:` URIs, the token hash and the confirmation code |
| `relay_auth.json` | the relay's challenge signatures and host frames |
| `push.json` | sealed pushes and their APNs payload |
| `messages.json` | an example of every message, which must decode and re-encode to the same JSON |

Two readers check them:

- **Rust.** `tests/golden.rs` fails when a file no longer matches the code.
- **Swift.** GirardKit's tests (`apps/ios/GirardKit/Tests`) read the files from here, not
  copies, and run in CI (`.github/workflows/ios.yml`) on every pull request that touches
  this crate. `tests/swift_coverage.rs` fails when no GirardKit test loads a vector file, so
  a new file needs a GirardKit test in the same change.
