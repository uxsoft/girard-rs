# Remote control

How a phone, or later another Girard, controls Girard on a desktop: through a relay you host,
with every session encrypted end to end so the relay is never trusted with what it carries.

What is built: the protocol contract ([`crates/remote_protocol`](../crates/remote_protocol)); the
relay ([`crates/relay`](../crates/relay)), which authenticates, splices, enforces its limits and
delivers pushes (APNs `direct`, or `forward` to another relay); the desktop host
([`crates/girard/src/remote`](../crates/girard/src/remote)); the iOS app
([`apps/ios`](../apps/ios/README.md)) and its package `apps/ios/GirardKit`; and Girard controlling
other Girards ([`crates/girard/src/remote/client`](../crates/girard/src/remote/client), "Girard as a
controller" below).

Designs:
- Desktop (Settings › Remote access, pairing, remote actions in the transcript):
  https://claude.ai/artifact/AkU85vJKxaJUCjYh6ZBw8J
- iOS app (Needs you, sessions, transcript, cards, board, pairing, notifications, settings):
  https://claude.ai/artifact/YTpc6P2fS9zZ933n6AojyZ
- Girard controlling Girard (direction A: a Remote computers fold in the sidebar; the remote
  session, its cards, pairing and states): https://claude.ai/artifact/MU8R6Gu8cnpzaCQKGJ993v

## Shape

```mermaid
flowchart LR
  P[iPhone · Girard for iOS] -- WSS --> R[Relay · crates/relay<br/>behind Traefik TLS]
  D[Girard desktop · host] -- WSS, dialled out --> R
  P <-. Noise KK / IKpsk2, end to end .-> D
  R -- HTTP/2, sealed blob --> A[APNs] --> N[Notification Service Extension<br/>opens the blob]
```

- **The desktop never listens.** It dials out to the relay and keeps one WebSocket open, so it
  works behind NAT, on Wi-Fi that changes, and without opening a port.
- **The relay is dumb and stateless.** It authenticates sockets, splices frames between a
  controller and its host, rate-limits, and sends pushes. It keeps nothing on disk: each host
  re-sends its allow-list when it connects. Self-hosted: one container (e.g. on Dokploy).
- **No accounts.** Every party is a key pair. A device is paired by scanning a QR code on the
  desktop and confirming a six-digit code there.
- **The phone sees a stable view of Girard,** not its internal records: `remote_protocol::rpc`
  maps sessions, transcript items and tickets into types that only grow.

## Keys and identity

Each host and each controller device holds two keys (`remote_protocol::keys`):

| Key | Algorithm | Used for | Who knows the public half |
|---|---|---|---|
| Noise static | X25519 | the end-to-end session | the paired peer only |
| Relay key | Ed25519 | signing the relay's challenge | the relay and the paired peer |

`host_id` / `device_id` is lowercase base32 of the first 16 bytes of
`SHA-256("girard-id/1" || relay public key)`: 26 characters, derived, so a QR code can't name one
host and carry another's key.

- **Desktop.** Private keys in the OS keychain through `crates/secrets` (service
  `dev.uxsoft.girard.remote.host`). Paired devices in `~/.girard/remote/devices.json`: name, both
  public keys, role, paired and last-seen times, APNs token, push key id, whether pushes are on
  for it (`push_enabled`, the desktop's switch) and whether it wants finished turns
  (`push_finished`). The push keys
  themselves are in the keychain.
- **iOS.** Keychain items with `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never synced to
  iCloud, in an access group shared with the Notification Service Extension. Optional Face ID lock.

## Pairing

Pairing only starts on the desktop, so a phone can never ask its way in.

1. **Offer.** Settings › Remote access › Pair a device makes a random 32-byte secret that is
   valid for 5 minutes. It shows it as a QR code (`remote_protocol::pairing`):
   ```text
   girard-pair:v1?relay=<url>&host=<host id>&hk=<host noise key>&hr=<host relay key>&s=<secret>&exp=<unix seconds>
   ```
   The host tells the relay only `SHA-256("girard-pair-token/1" || secret)`, as a pending pairing
   token (`relay::ClientMessage::Allow`).
2. **Connect.** The phone scans the QR code. `PairingOffer::parse` refuses an offer that has
   expired, and a relay that isn't `wss://` (plain `ws://` only to the phone itself, for
   development; `pairing::check_relay`). The phone then connects to `/v1/connect/{host}`, signs
   the relay's challenge and presents the token hash. The relay lets that hash through once.
3. **Handshake.** The phone runs **`Noise_IKpsk2_25519_ChaChaPoly_SHA256`** with the secret as the
   PSK. The host's static key comes from the QR code. Only someone who scanned it can finish the
   handshake, and the host learns the phone's static key. The phone then sends
   `rpc::ControllerMessage::Pair { device_name, relay_public, … }`.
4. **Confirm.** Both screens show a six-digit code (`pairing::confirmation_code` of the
   handshake hash). On the desktop the user approves the device, picks *Control* or *Only watch*,
   or declines. The host answers `PairAccepted { device_id, role, push_key }` or `PairRejected`,
   adds the phone's relay key to the allow-list, and closes. The secret is spent either way.
5. **Afterwards.** Every connection runs **`Noise_KK_25519_ChaChaPoly_SHA256`**: both static
   keys are known, so neither side reveals anything to a stranger.

The prologue of both patterns is `"girard-pair/1" | "girard-remote/1" || 0x00 || host id`, so the
relay can't splice a session onto another host. Only primitives CryptoKit has are used.

## The relay

Two WebSocket endpoints (`remote_protocol::relay`):

| Endpoint | Who | Binary frames |
|---|---|---|
| `GET /v1/host` | one per host | `channel (u32 BE) || Noise message`: all its controllers, multiplexed |
| `GET /v1/connect/{host_id}` | one per controller session | a bare Noise message |
| `GET /healthz` | probes | — |

Text frames carry JSON control messages.

1. **Challenge.** The relay speaks first with `Challenge { nonce }`.
2. **Auth.** The client signs
   `"girard-relay-auth/1" || 0x00 || "h"|"c" || nonce || host id` (`relay::auth_message`) with its
   relay key. It sends the signature as `AuthHost` or `AuthController` (the latter optionally
   with a pairing token).
3. **Ready.** The relay answers `Ready`, or `Error` and closes.
4. **For hosts:** `Allow { devices, pairing }` replaces the allow-list. The relay sends
   `Opened { channel, peer }` and `Closed { channel }` as controllers come and go. `Close` drops a
   controller, and `Push` sends a notification.
5. **Refusals look the same.** An unknown host, an offline host, a host that hasn't sent `Allow`
   yet and a device that isn't allowed all get the same `unavailable` error, so the relay doesn't
   confirm that a host id exists.
6. **One socket per host.** A second authenticated `/v1/host` socket for the same id replaces the
   first. The first is closed along with its controllers, and the new one starts with an empty
   allow-list until it sends `Allow`.
7. **Channels.** Each controller gets a `u32` channel on its host, not reused while open. A pairing
   token lets one controller through before its `expires_at`, and is then spent. Unknown client
   messages are ignored; any other message out of place is a `protocol` error.

Hardening, enforced by the relay:
- Binary frames are capped at one Noise message (65,535 bytes) on `/v1/connect` and at that plus
  the 4-byte channel id (65,539) on `/v1/host` (`relay::MAX_CONTROLLER_FRAME`,
  `MAX_HOST_FRAME`). Text frames are capped at 64 KiB, and the challenge must be answered within
  10 s.
- Limits on connections per IP per minute, controller channels per host, and total hosts
  (`RELAY_MAX_*`). An IP (an IPv6 /64) over its limit gets HTTP 429 before any upgrade. Behind a
  proxy, `RELAY_TRUST_PROXY=1` counts the last `X-Forwarded-For` hop, the one that proxy added,
  instead of the proxy's own address. Earlier hops are whatever the client sent.
  `RELAY_TRUST_PROXY=cloudflare` is for Cloudflare in front of that proxy: when the hop is one of
  Cloudflare's addresses, the client is the one in `CF-Connecting-IP`. A client that skips
  Cloudflare can send that header too, so from any other hop it is ignored. The limit on forwarded
  pushes counts the same address.
  A host over `RELAY_MAX_HOSTS`, or an allowed controller over the channel limit, gets
  `rate_limited`.
- Each socket has a bounded send queue, and nothing is buffered without bound. A sender waits
  while the queue is full: a controller's burst slows only that controller, and a host waits for a
  slow controller. A socket that can't take a frame for `RELAY_WRITE_TIMEOUT_SECS` is dropped,
  whether its client stopped reading or its queue stayed full. A dropped controller loses its
  channel, and a dropped host reconnects.
- Idle pings every `RELAY_PING_SECS`. A socket silent for `RELAY_IDLE_TIMEOUT_SECS` is closed, and
  controllers are dropped when their host goes away.
- Payloads are never logged; ids are hashed in logs.
- A distroless, non-root, read-only container. Plain HTTP on 8080, with TLS terminated by Traefik.
  End-to-end security doesn't depend on that TLS; it only hides metadata from the network.

## Inside a session

Noise transport messages carry JSON (`remote_protocol::rpc`), split into frames
(`remote_protocol::framing`).

- **Framing.** Each frame's plaintext is a flag byte (`0x01` last, `0x00` more) followed by up
  to 65,518 bytes. A message is at most 16 MiB: a longer one is refused once and its remaining
  frames are dropped, so the session carries on. A frame with any other flag means the peer is
  broken, and the session must be closed (`framing::Reassembler`).
- **Version check.** The controller sends `Hello { protocol, client, capabilities }`. The host
  answers `Welcome { protocol, host, role }`, or closes if the major versions differ.
- **Newer minor versions.** These only add things, and older readers cope:
  - Unknown fields are ignored.
  - Unknown message types, replies, events, relay messages and enum values (roles, stages,
    statuses, error codes) decode as `unknown`, without failing the message around them. A
    controller treats an unknown role as *view*.
  - A host that can't decode a request still answers it by its id
    (`rpc::ControllerMessage::decode`): `unsupported` for a method it doesn't know, `invalid` for
    bad parameters.
  - Examples of each are in `testdata/messages.json` (`newer`, `undecodable`).
- **Requests.** `{"type":"request","id":7,"method":"session.send","params":{…}}` is answered by
  `{"type":"response","id":7,"ok":{…}}` or `…"error":{"code","message"}`.
- **Events.** `{"type":"event","event":"items",…}` arrive for whatever the controller subscribed
  to. Since 1.1, `items` carries the transcript's `total`: items from that index on are gone, for
  example after the conversation was rewound, and the controller drops them. Since 1.2, `device.set_push` takes
  `finished`. Since 1.3, a device can rename itself with `device.rename`. Since 1.4, a device can
  add, read, edit and delete tickets, answer code reviews, switch a session's model and mode, and
  send pictures; projects carry `orchestrator_session_id` and sessions their `mode`. Since 1.5, `session.options` lists the modes a plan can be approved in (`approve_modes`, `approve_mode`), and approving a ticket's plan moves
  the ticket to In Progress. Since 1.6, an agent's requests to use the computer or change an MCP
  server are cards of their own, rows carry the buttons the desktop shows on them, and projects
  can be created and cloned. Since 1.7, a device can read what changed in a session and the lines
  of an edit, follow the agent's task list, see and switch a board's Autopilot, and choose who
  works on a ticket. Since 1.8, a device can browse, search and read a session's files, and a
  *Control* device can open the web servers running on the computer; `tool` items name the file
  they are about in `file`.

| Method | Role | Does |
|---|---|---|
| `ping` | view | `pong` |
| `projects.list`, `sessions.list{project_id?}` | view | the sidebar's projects and sessions, with status and what each waits for |
| `attention.list` | view | everything waiting for the user, newest first |
| `session.subscribe{session_id, from_ix?, limit?}` / `session.unsubscribe` | view | a `Snapshot` of the transcript (paged), then `items` upserts (a streaming reply re-sends its index) and `session_changed` |
| `tickets.list{project_id, stages?}` | view | the board, with the columns each ticket may move to |
| `device.set_push{apns_token?, finished?}` | view | registers or clears this device's push token, and whether a finished turn pushes too (off when absent); allowed to *view* devices because it only changes how the host reaches that device |
| `device.rename{name}` | view | renames this device as the desktop's settings and activity show it (1–64 characters, trimmed); the phone uses it when the name is edited while the desktop approves the pairing, and from its settings |
| `ticket.get{ticket_id}` | view | 1.4: `ticket_detail`: the ticket, its description (Markdown), its attachments (`name`, `image`), whether `ticket.edit` takes it, and why `ticket.delete` would be refused (`delete_block`) |
| `ticket.attachment{ticket_id, name}` | view | 1.4: `file{name, mime, data}`, one attached picture (images only, at most 8 MiB) |
| `session.options{session_id}` | view | 1.4: `session_options`: the models the session's harness offers (as the desktop's Custom picker), the modes, the current ones, and why either is fixed (`model_locked` when an agent preset sets the model, `mode_locked` while a ticket plans). Since 1.5 also `approve_modes`, the modes a plan card can be approved in (most autonomous first, never the plan mode), and `approve_mode`, the one to offer first: the ticket's execution mode while it plans |
| `session.changes{session_id}` | view | 1.7: `changes{target?, files}`: the files changed in the session's checkout with lines added and removed. A ticket's whole branch against its merge target (`target`), uncommitted work included; elsewhere the uncommitted changes. Empty without a Git checkout |
| `session.diff{session_id, path, all?}` | view | 1.7: `diffs{files}`: the lines of one of those files, in hunks, the first 40 or with `all` up to 2,000; `hidden` counts the rest and `note` says why there are none. Any other path is `not_found` |
| `item.diff{session_id, ix, all?}` | view | 1.7: `diffs`, one per file, for a `permission` or `tool` item that carries `files` |
| `session.tasks{session_id}` | view | 1.7: `tasks`: the agent's task list, each `pending`, `in_progress` or `completed` |
| `board.get{project_id}` | view | 1.7: `board`: whether Autopilot is on, the ticket it works on with its step and when it reached each, the To Do queue, and why it switched itself off (`paused`) |
| `files.list{session_id, path?}` | view | 1.8: `files{entries, more}`: a folder of the session's checkout (`""` is the checkout), folders first, each entry `{name, path, dir, status?, changed}`; at most 2,000. Never `.git` or what Git ignores |
| `files.find{session_id, query}` | view | 1.8: `files`: the 50 files whose path matches best |
| `file.read{session_id, path, exact?}` | view | 1.8: `file{name, mime, data}`, one of those files, at most 8 MiB; `name` is its path in the checkout. `path` may be absolute, carry a line, or be the end of a path, as agents write them, unless `exact` |
| `session.send{session_id, text, images?}` | full | sends as the user: steers a running turn or starts one. Since 1.4 with up to 4 pictures (`{mime, data}`, JPEG or PNG, at most 6 MiB each); the text may then be empty |
| `session.stop{session_id}` | full | the Stop button |
| `session.configure{session_id, model?, mode?}` | full | 1.4: switches the model (`{provider, id}`, one `session.options` lists) or the mode; a fixed one is `forbidden` |
| `card.respond{session_id, request_id, answer}` | full | answers a permission, question, plan or elicitation card, found by its request id, or since 1.4 a code review (`review:<ix>`, answer `{kind: "review", findings, send}`). Approving the plan of a ticket that plans moves the ticket to In Progress, as the desktop's Approve plan does, answered once the move finished; its `mode` becomes the ticket's execution mode. A plan that isn't final yet is a `conflict` that says so |
| `item.act{session_id, ix, action}` | full | 1.6: presses one of the buttons a `notice` lists in `actions` (below). One that is no longer offered is a `conflict` |
| `project.options` | full | 1.6: `project_options`: the accounts and owners a repository can belong to, the last choices, the projects folder's name, and the running and lately ended jobs |
| `github.repos{account, query?}` | full | 1.6: `repos{repos, more}`: up to 100 of the account's repositories whose name or description matches, most recently pushed first |
| `project.create{name, github?: {owner, private}}` | full | 1.6: creates a project, with a GitHub repository if asked. Answered at once with a `project_job` |
| `project.clone{account, repo}` | full | 1.6: clones `owner/name` as a project, likewise; an existing clone of it is just added |
| `project.cancel{job_id}` | full | 1.6: stops a running job and removes the folder it made |
| `ticket.move{ticket_id, stage}` | full | moves a ticket, as dragging it would |
| `ticket.create{project_id, title, description?, stage, images?, setup?}` | full | 1.4: adds a ticket to Backlog or To Do (title ≤ 500 characters, description ≤ 100,000, up to 4 pictures). `ticket{ticket, notice?}`; `notice` says why a ticket meant for To Do stayed in Backlog. Since 1.7 `setup` says who works on it, without changing what the desktop's next ticket starts with |
| `ticket.edit{ticket_id, title?, description?, add_images?, remove?, setup?}` | full | 1.4: changes a ticket that hasn't started, as the desktop's edit dialog; `remove` names attachments to drop |
| `ticket.delete{ticket_id}` | full | 1.4: deletes a ticket as the desktop's Delete does (its session, worktree and branch too), answered once that finishes; refused with the same reason the desktop gives |
| `ticket.options{project_id, ticket_id?}` | full | 1.7: `ticket_options`: the agents, the harnesses that can run here with their models and modes (never a plan mode), and the ticket's `setup`, or what a new one gets |
| `board.set_autopilot{project_id, on}` | full | 1.7: the board's Manual \| Autopilot switch, answered with the `board` |
| `servers.list{session_id}` | full | 1.8: `servers{servers: [{port, process}]}`: the ports the session's own processes listen on |
| `tunnel.open{session_id, port}` | full | 1.8: `tunnel{id}`: connects to that port of the computer's loopback interface |
| `tunnel.write{id, data}`, `tunnel.ack{id, bytes}`, `tunnel.close{id}` | full | 1.8: the device's side of a tunnel (below) |

**Code reviews.** Since 1.4 a code review's findings are a `review` item (`request_id`
`review:<ix>`, `reviewer`, `findings: [{checked, text, severity?}]`, `decision`) instead of an
`other` label, and a pending one is in `attention.list` as `review`. The answer carries the
findings as the user left them, checked, reworded or added (at most 200, each ≤ 20,000
characters, none empty): `send: true` sends the checked ones to the agent, as the desktop's Send
does; `send: false` dismisses the review.

**Agents' requests.** Since 1.6 a `computer_access` item says which apps an agent wants to use,
their warnings, why, and whether allowing gives it the whole desktop (`whole_desktop`); an
`mcp_request` item says which MCP server it wants to add, change or remove, with the exact
command or URL. Both are answered with `{kind: "permission", choice}`, `allow` or `deny`;
`allow_always` is `invalid`, since these are asked every time. An `mcp_request` with
`desktop_only` can be denied from a device but not allowed: entering secrets, signing in,
Microsoft 365 changes, and commands too long to send whole. The host checks this itself and
answers `forbidden`. A server allowed without the secrets it needs tells its agent they are
missing.

**Buttons on rows.** Since 1.6 a `notice` carries `actions: [{id, label, destructive}]`: *Retry
setup* and *Continue anyway* for a failed worktree setup, *Retry* and *Cancel* for a container,
*Retry* for a failed turn, *Compact & continue* and *Start new conversation* for one that grew
too long. Rows are sent again when their buttons come or go. Notices about signing in say to do
it on the computer.

**Project jobs.** A device gives up on a request after 30 seconds and a clone can take minutes,
so creating and cloning run as jobs. `project_job{job}` events carry the `state`: `running` with
a `step`, `failed` with a `message`, or `done` with the `project_id` and a `warning` if the first
push failed. They go to device sessions that asked about projects, and a device that reconnects
finds its job in `project.options`. A job that fails or is cancelled removes only the folder it
made itself, and keeps it once its GitHub repository exists. At most three run at once.

**Files.** Since 1.8 the list that search and *Open file* use on the desktop (`FileIndex`: what
`git ls-files` shows, tracked and untracked without ignored files; outside Git, everything but
hidden and ignored files) is also the list of what a device may see. A path is looked up in it,
never opened as asked, so `..`, `.git/config` or an ignored `.env` are `not_found`. A symlink is
followed only to another file on the list. A miss reads the list again first, so a file an agent
just wrote is found.

**Tunnels.** A tunnel is one TCP connection to a port of the computer, carried in the encrypted
session. The host connects to `127.0.0.1`, else `::1`, and never to another machine; Girard's own
ports are refused. It sends nothing until the device's first `tunnel.write` or `tunnel.ack`, so
the device knows the id before data arrives. Then `tunnel_data{id, data}` events carry up to
32 KiB each, with at most 256 KiB not yet acknowledged, so a page can't outrun a slow phone.
`tunnel_closed{id}` follows when the server hangs up. A device has at most 32 open, and they close
with its connection, when it is revoked and when its role changes. The events go only to the
device that opened the tunnel. A server in a container isn't in `servers.list`, but its published
port can be opened by number.

**Work in progress.** Since 1.7 a session carries `tasks {done, total, step?}` while its agent
has a list to show, a ticket carries `agent`, the name of who works on it, and `permission` and
`tool` items that edit files list them in `files`. `board_changed{project_id, board}` follows
Autopilot. Diffs are read off the main thread, name files relative to the checkout, never say
where the checkout is, and cut lines at 1,000 characters. `setup` is `{agent}` or `{harness,
model}`, each with an optional `mode`; anything `ticket.options` doesn't offer is `invalid`.

**What remote access can never do,** whatever the role: change settings, enter or read secrets,
sign in to providers or MCP servers, or pair or revoke devices. Nor can a device start computer
use or change an MCP server by itself; a *Control* device can only answer an agent that asks.

## Push notifications

When a session starts waiting for the user, the host does the following for each device that
has a push token:
1. It seals a `PushBody { session_id, project, title, kind, request_id?, text }` under that device's
   `push_key` with ChaCha20-Poly1305 (AAD `"girard-push/1"`, `0x01 || nonce || ciphertext`;
   `remote_protocol::push`).
2. It sends the sealed body to the relay as `Push`, with the session id as its collapse id, so
   a newer push about a session replaces the older one on the phone.

What pushes (`crates/girard/src/remote/push.rs`, `workspace/remote_push.rs`):
- **A new card:** a permission, question, plan, elicitation, MCP request, computer access or
  review findings. Each card pushes once, however often the session changes while it waits; a
  second card while the first waits pushes again. Cards already waiting when Girard starts, or
  shown when a transcript is read back, don't push.
- **A turn that ended in an error,** once per error.
- **A finished turn,** only to devices that asked for it with `device.set_push{finished: true}`.

What doesn't: anything while desktop notifications are off (Settings › General), a session in
view in Girard's focused window, a device that has the session subscribed (it is looking at
it), a device whose switch is off in Settings › Remote access, and anything while the relay is
away (pushes aren't queued).

The relay sends APNs a generic alert ("Something needs you") with `mutable-content: 1` and the
blob in `g`. The app's Notification Service Extension opens it and shows the real text. Neither
the relay nor Apple sees the text.

The blob doesn't say which host sent it: the extension tries each paired host's push key, and
the one that opens it names the host. `request_id` is the card's request id, absent for errors,
finished turns and review findings (and from hosts before it); a phone uses it to open the card
and to answer a permission from the notification with `card.respond`. A request id over 128
bytes is left out rather than cut.

Self-hosted relays don't hold the App Store app's APNs key. `RELAY_APNS_MODE=forward` passes the
sealed push to a push service run by whoever ships the app, and the blob stays sealed.
`direct` uses your own key for your own build.

The relay answers each `Push` with `PushResult { id, ok, reason }`. Results arrive as deliveries
finish, not necessarily in order. Before anything goes out, the relay checks two things:
- **Size.** `sealed` must be 1 to 2880 bytes (`push::MAX_SEALED`). In base64 that is 3840
  characters, which leaves room for the generic alert in APNs's 4096-byte payload.
- **Rate.** A host may send `RELAY_MAX_PUSHES_PER_HOST_MINUTE` pushes a minute (default 60),
  counted by host id, so reconnecting doesn't reset the count. A push refused without asking
  anyone (push is off, or the size, token or collapse id is wrong) is answered at once and
  doesn't count.

Device tokens, sealed bodies and provider tokens are never logged.

**`direct`.** The relay POSTs to `https://api.push.apple.com/3/device/{token}`, or to
`api.sandbox.push.apple.com` with `RELAY_APNS_SANDBOX=1`, over HTTP/2. It sends these headers:
- `authorization: bearer <JWT>`: ES256, signed with the `.p8` key, `kid` = key id,
  `iss` = team id. The relay mints a new one every 50 minutes, or sooner if APNs refuses it.
- `apns-topic`: `RELAY_APNS_TOPIC`.
- `apns-push-type: alert` and `apns-priority: 10`.
- `apns-expiration`: an hour out.
- `apns-collapse-id`: when the host gives one.

The body is exactly `push::apns_payload(sealed)`. Each request may take 10 s, and a whole
delivery, including the retry with a new token, may take 15 s. The key is read at startup, and
an unreadable key stops the relay.

**`forward`** POSTs the push to `RELAY_APNS_FORWARD_URL` with
`Authorization: Bearer $RELAY_APNS_FORWARD_SECRET` and `Girard-Forwarded: 1`, and waits up to
20 s for the answer, longer than the other side's own delivery:

```http
POST /v1/push
Authorization: Bearer <secret>
Girard-Forwarded: 1
Content-Type: application/json

{"apns_token": "<hex>", "sealed": "<base64url, no padding>", "collapse_id": "<optional>"}
```

The answer is `200 {"ok": true}` or `200 {"ok": false, "reason": "Unregistered"}`
(`push::ForwardPush` and `push::ForwardResult`). Errors that aren't about delivery are plain
statuses:

| Status | Meaning |
|---|---|
| `401` | wrong or missing secret (the `Bearer` scheme is matched in any case) |
| `404` | the service doesn't forward |
| `400` | bad JSON |
| `413` | body over 16 KiB |
| `429` | too many requests from this address |

Every relay serves this API itself when `RELAY_PUSH_SECRET` is set. It delivers through its own
mode, so a self-hosted relay can forward to one in `direct` mode. That relay limits each caller
to `RELAY_MAX_FORWARDED_PUSHES_PER_IP_MINUTE` requests a minute (default 600). It counts every
request before checking the secret, so wrong guesses use up the budget too.

Forwarding is one hop. A relay in `forward` mode answers a request marked `Girard-Forwarded`
with `forward_loop` instead of forwarding it again. A chain that comes back to itself therefore
ends at once, including a relay forwarding to its own `/v1/push`.

The host drops a device's token when the `PushResult` of a push to it says `BadDeviceToken` or
`Unregistered`, unless the device registered another token since, and logs it in Activity
("Push token dropped"). Other failures are only logged to the console. A push the host hands
over while the relay socket isn't signed in is refused at once (`not_connected`), and pushes
still unanswered when the socket goes are forgotten.

The `reason` in a `PushResult` is one of these:

| Reason | Meaning |
|---|---|
| APNs's own, e.g. `BadDeviceToken`, `Unregistered`, `DeviceTokenNotForTopic`, `TooManyRequests` | passed through unchanged; drop the token on `BadDeviceToken` or `Unregistered` |
| `PayloadTooLarge` | `sealed` was empty or over 2880 bytes |
| `BadDeviceToken` | also used when the token isn't 64–200 hex digits |
| `BadCollapseId` | collapse id over 64 bytes |
| `rate_limited` | over the per-host limit, or the forwarder answered `429` |
| `push_unavailable` | `RELAY_APNS_MODE=off` |
| `unreachable` | APNs didn't answer in time (10 s a request, 15 s a delivery), or the forwarder didn't answer in 20 s |
| `forward_loop` | the forwarder would have forwarded the push again: `RELAY_APNS_FORWARD_URL` leads back to a forwarding relay |
| `apns_<status>`, `forward_<status>`, `forward_failed` | an error answer without a reason |

## Desktop host

`crates/girard/src/remote/`:
- `keys.rs`: the host's Noise and relay keys, made once and kept in the keychain (service
  `dev.uxsoft.girard.remote.host`, accounts `noise` and `relay`), and each device's push key
  (account `push.<device id>`). Keychain calls run off the UI thread.
- `devices.rs`: `~/.girard/remote/devices.json`, and the `Allow` message built from it. A file
  that can't be read is kept as `.bad` and never saved over.
- `host.rs`: `HostCore`, the relay protocol and one Noise responder per channel without I/O, and
  `run`, the socket on the shared runtime. It reconnects with jittered backoff (1 s doubling to
  60 s), sends `Allow` after `Ready` and whenever the devices or the pending pairing change, and
  closes a device's channels when it is revoked or its role changes, so it reconnects with the
  role it has now.
- `pairing.rs`: one offer's `IKpsk2` responder. Whatever happens to an offer spends it: accepted,
  declined, expired, cancelled, or a handshake that fails. A wrong secret only shows on the phone
  (the PSK is mixed in at the second message), so the host sees no `Pair` request and nothing
  can be approved. The `Pair` request must name the relay key the relay authenticated for that
  channel, so it can't claim an already paired device's id. A request already waiting for the user
  stays approvable after the 5 minutes.
- `push.rs`: which session changes push (`PushTracker`). The workspace feeds it each session's
  status and pending cards (`workspace/remote_push.rs`); `RemoteHub::push` seals the body for
  each device that takes it, reading its push key from the keychain once, and handles
  `PushResult`.
- `audit.rs`: the Activity tab, `~/.girard/remote/activity.jsonl`, kept 30 days: pairing,
  declining, revoking, role changes and connections, and every remote action with its device,
  time, and session or ticket ("Allowed Bash", "Moved a ticket", …). Refusals are logged too
  ("Refused: session.send").
- `mapping.rs`: Girard's records as the protocol shows them. `ChatItem` becomes `RemoteItem`:
  - Tool output is cut at 4 KB (`truncated`), with a one-line summary.
  - Cards keep their request id.
  - `mcp_desktop_only` decides which MCP requests a device may only deny.
  - `row_actions` lists the buttons each row offers now, for the rows sent and for `item.act`.
  - A message's `sender` names the device, session or automation it came from.

  It also builds `SessionSummary`, `Attention`, `ProjectSummary` (the folder's name, never its
  path) and `TicketSummary`.
- `tunnel.rs`: the tunnels to local servers, on the shared runtime, and which ports have a
  listener. Their bytes don't pass through the workspace; it only checks that the session exists.
- `mod.rs`: `RemoteHub`, what Settings › Remote access shows. Its settings are in
  `~/.girard/remote/remote.json`: `enabled` (off by default), `paused` (disconnected until Resume,
  across restarts) and `relay_url` (empty until set).
- `settings.rs`, `dialogs.rs`: the page (design C2), Pair a device, and Change relay. *Test* opens
  `/v1/host`, reads the relay's `Challenge` and closes without signing in, so the live connection
  is left alone; *Use this relay* is enabled only after a successful test of that exact URL.

Requests reach the GPUI app the way agent tools do:
- **Roles are enforced on the host.** `HostCore` answers `ping` itself and refuses a request
  that comes before `Hello`. It also refuses every call a *view* device's role doesn't allow
  (`Call::is_read_only`), so such a call never reaches the app.
- **The bridge.** Other requests reach `RemoteHub` as `Event::Request`. It keeps a device's push
  token and name itself (`device.set_push`, `device.rename`) and hands the rest to the workspace as a `RemoteRequest
  { device, call, reply }`. They go over a channel drained by `workspace/remote_peer.rs`, as
  `Workspace::start_peers` does for agent tools. Answers and events go back as `Command::Send`
  and `Command::Broadcast`.
- **What a call does.** `remote_call` is the only way in, and it has no call for settings,
  secrets, signing in or pairing:
  - `session.send` delivers as `Sender::Remote { device }`. It steers a running turn, starts one,
    or queues.
  - `session.stop` calls `Session::request_stop`.
  - `card.respond` finds the card with `Transcript::find_request` and calls the decision
    methods in `session/decisions.rs`. A card already answered is a `conflict`.
  - Computer-access and MCP-request cards go through `decide_computer_access` and
    `decide_mcp_request`, always without secret values.
  - Projects are created in `workspace/remote_projects.rs`, sharing `project_create.rs` with the
    New Project dialog and `github::clone` with the Clone dialog. They go in the folder the
    desktop last used, and are added with `register_project`, which leaves what the desktop
    shows alone.
  - A message's pictures are saved as the desktop saves pasted ones (`prepare_image`: the format
    is read from the bytes, and one over 2000 px or 3.75 MB is scaled down) and ride on the queued
    message (`deliver_peer_message_with`).
  - A code review's answer is written with `Session::edit_review`, then decided by
    `decide_review`, the window-less core of the desktop's Send and Dismiss.
  - `ticket.create`, `ticket.edit` and `ticket.delete` reuse what the agent tools and the
    desktop use (`peer_tickets.rs`, `start_ticket_deletion`); uploaded pictures are saved on the
    background executor and the device is answered after. Everything is in
    `workspace/remote_actions.rs`.
  - `session.configure` applies the model with `set_session_model`, which leaves the desktop's
    last-used model alone, and the mode with `Session::set_mode`.
  - `ticket.move` calls `move_ticket`, which checks and saves the move without a window and
    returns why it refused. The steps that need the window run right after, in the workspace's
    own window, and the device is answered once they finish. A move to Merge changes the stage
    only then. A remote move never switches the conversation shown.
  - An elicitation's answer is checked against its form, as the desktop card checks it.
  - Files and servers are in `workspace/remote_files.rs`: the shared `FileIndex` off the UI
    thread, and `processes::of_session` matched with the listening ports. Opening a server is
    logged in the Activity tab once per 10 minutes and port, not per connection.
- **Subscriptions.** A subscription observes the `Session` and diffs its transcript by revision
  and length. It sends `items` upserts: new rows, the row still streaming as it grows, and cards
  and tools that changed. A transcript that got shorter sends its latest page and its new
  `total`. A subscription ends when the device unsubscribes, its channel closes, or the host
  stops (paused, turned off, or switched to another relay).
- **Events.** Whatever changes the workspace sends connected devices `session_changed`,
  `session_removed`, `ticket_changed`, `projects_changed` and `attention_changed`. Each is
  compared with what they were last told and sent at most every 250 ms. A summary is rebuilt
  only when a cheap mark of what it is made of changed. A ticket's `can_move_to` in
  `ticket_changed` may lag, and `tickets.list` reads it fresh.
- **In the transcript.** A message from a device reads "From <device>" under its bubble. A card
  a device answered reads "Allowed from <device> · 14:02" (`SessionRecord::remote_marks`). The
  conversation's header says "<device> is watching" while one is subscribed.

## Girard as a controller

One Girard can control another, a laptop driving a workstation, with exactly the protocol the
phone uses and only the v1 methods. Nothing in `remote_protocol` changed for it.
`crates/girard/src/remote/client/`:
- `keys.rs`: the controller's Noise and relay keys, one identity for this computer, like a
  phone's, in the keychain (service `dev.uxsoft.girard.remote.controller`, accounts `noise` and
  `relay`). The `push_key` a host sends in `PairAccepted` is not kept: the desktop has no APNs.
- `hosts.rs`: the computers it controls, in `~/.girard/remote/hosts.json`: name (the host's
  own until renamed), platform, version, relay URL, both host public keys, role, paired and
  last-seen times. A file that can't be read is kept as `.bad` and never saved over.
- `core.rs`: `ClientCore`, one controller socket without I/O: `AuthController` (with the
  pairing token when pairing), the `IKpsk2` or `KK` initiator, framing, `Hello`, and request
  ids matched to responses. An unknown role counts as *view*.
- `conn.rs`: `pair`, for a pasted `girard-pair:` link (it shows the confirmation code, then
  waits for the host's answer; the host closes the channel after `PairAccepted`, so the session
  dials again with `KK`), and `run`, one `/v1/connect/{host}` socket per paired computer on the
  shared runtime, opened at startup and reconnected with the host's backoff (1 s doubling to
  60 s). A relay `unavailable` or a failed `KK` reads as unreachable: asleep, paused, or it
  removed this computer.
- `mod.rs`: `RemoteComputers`. When a computer says `Welcome` it asks `projects.list`,
  `sessions.list` and `attention.list`, then follows the change events. A remote session open
  in the main pane is a `session.subscribe` (unsubscribed when closed, resubscribed after a
  reconnect), kept current from `items` upserts (`transcript.rs`).
- `view.rs`, `cards.rs`: the remote session, rendered from `RemoteItem`s, not through the local
  transcript: tool rows (output cut at 4 KB says so), markdown, and permission, question, plan
  and elicitation cards answered with `card.respond`. Plans are approved in the host's most
  autonomous mode, as from the phone. A form an elicitation card can't fill, a sign-in URL, and
  MCP-request and computer-access cards (shown read-only) are answered on that computer or from
  a phone. The composer is text
  only (`session.send`, Stop is `session.stop`); a *view* role replaces it with a note.
- `dialogs.rs`: Add a remote computer: paste the link (parsed as you type: relay, expiry, or
  what's wrong), name this computer, compare the code, wait for approval. Pairing is paste
  only; the host's Pair a device dialog has Copy link.

In the sidebar (`workspace/sidebar/remote_tree.rs`) each computer is a fold under Remote
computers: its status (a green dot, a spinner, or Offline), how many sessions need you, and
its sessions newest first. Its menu renames it, reconnects or forgets it. The rail has a
Monitor tile with the same in its menu. A remote computer's attention only badges its row and
tile; it never joins this computer's Needs you group or its notifications.

`workspace/remote_client_tests.rs` runs two Girards in one process, each a headless app with
its own workspace, through a real relay started in the test: pair, list, open a session from
the sidebar and answer its card. Secrets are in memory there (`secrets` feature
`test-support`).

## Threat model

| Threat | Outcome |
|---|---|
| The relay, or its host, is compromised | It sees which ids connect, when, and how much. It can drop or delay traffic, but can't read, change, replay or inject it (Noise AEAD with ordered nonces; prologue bound to the host id). |
| Network attacker | TLS to the relay, and Noise inside it. |
| Someone photographs the QR code | They must use it within 5 minutes and before the real phone. The desktop then shows a device and a code that don't match the user's phone. The user declines, and the secret is spent. |
| A phone is stolen | Its keys don't leave its keychain and aren't synced. Face ID lock is optional. Revoking it on the desktop removes it from the allow-list and deletes its key, so KK fails. A *view* device can't act at all, but reads transcripts and every file in the sessions' folders that Git doesn't ignore. Until it is revoked, a *Control* phone can also reach servers on the computer's localhost, send messages to agents, approve commands, and allow an agent computer use or an MCP server, all of which can run anything you can. Turn on the Face ID lock, which every answer asks for, or pair with *Only watch* if you don't need to answer. |
| A malicious or prompt-injected agent | Remote access adds nothing an agent can reach: the remote API isn't one of Girard's MCP tools, and an agent's messages can't pair devices. |
| A malicious controller app or a downgrade | The version is negotiated inside the encrypted session. Roles are enforced on the host, not the phone. |
| A hostile web page in a session's folder | On the phone it runs in WebKit without a bridge to the app, storage or cookies. Its scripts can read the session's files (not ignored ones) as the page itself does; a content policy stops them sending requests or forms elsewhere, though not every trick, such as an address in a picture. Links to other sites open only when tapped, in Safari. |
| Another app on the phone | While a server's page is open and Girard is in front, its port is open on the phone's own loopback interface, where other apps could reach the server too. It closes with the page. |
| DoS on the relay | Limits per IP and per host, frame caps, auth timeouts. No state to exhaust beyond memory per connection. |
| Push contents | Sealed per device. Apple and the relay see only the generic alert. |

## Repository layout

| Path | What |
|---|---|
| `crates/remote_protocol` | The contract: keys, Noise, pairing, framing, RPC and relay messages, push sealing, the JSON schema (`schema/`) and test vectors (`testdata/`) |
| `crates/relay` | The relay server, `girard-relay`, and its Dockerfile |
| `crates/girard/src/remote/` | The desktop host |
| `crates/girard/src/remote/client/` | The desktop as a controller of other Girards |
| `apps/ios/` | Girard for iOS: the `GirardKit` Swift package, the app, the notification extension |
| `crates/model_gateway` | Unrelated: the local *model* gateway for harnesses, renamed from `gateway` to free the word |

The Swift code passes the same vectors as the Rust code, read straight from
`crates/remote_protocol/testdata/`. After any protocol change, run
`cargo run -p remote_protocol --bin gen_vectors`; a test fails while the committed files are
stale.

## Deployment

The relay ships as a container image, `ghcr.io/uxsoft/girard-relay`, for linux/amd64 and
linux/arm64. Each release pushes `:<version>` and `:latest` (`release.yml`). GHCR packages start
out private, so make the package public once after the first release, or give the host a registry
login. `mise run relay-image` builds the same image locally as `girard-relay`, and `mise run relay`
runs the relay straight from the workspace.

The relay keeps nothing on disk, so run it with a **read-only root filesystem**. It needs no
writable path or tmpfs. The image is distroless and runs as non-root, with no shell or curl.
`girard-relay --healthcheck` asks the running relay for its own `/healthz` and exits 0 when it
answers 200. It is the image's `HEALTHCHECK` and the command to use in compose or Dokploy.

```sh
docker run --rm --read-only -p 8080:8080 ghcr.io/uxsoft/girard-relay
curl localhost:8080/healthz   # {"status":"ok","version":"…","protocol":…}
```

### docker compose

```yaml
services:
  relay:
    image: ghcr.io/uxsoft/girard-relay:latest
    restart: unless-stopped
    read_only: true
    ports:
      - "8080:8080"
    environment:
      RUST_LOG: info
      # Behind a proxy that appends X-Forwarded-For (Traefik, Caddy, nginx),
      # so connection limits count clients rather than the proxy.
      # With Cloudflare in front of that proxy: cloudflare.
      # RELAY_TRUST_PROXY: "1"
      # Push straight to APNs with the app's token key (see Push
      # notifications), or set RELAY_APNS_MODE: forward with
      # RELAY_APNS_FORWARD_URL and RELAY_APNS_FORWARD_SECRET instead.
      # RELAY_APNS_MODE: direct
      # RELAY_APNS_KEY_FILE: /run/secrets/apns.p8
      # RELAY_APNS_KEY_ID: ABC123DEFG
      # RELAY_APNS_TEAM_ID: TEAM123456
      # RELAY_APNS_TOPIC: cz.uxsoft.girard
    # volumes:
    #   - ./AuthKey.p8:/run/secrets/apns.p8:ro
    healthcheck:
      test: ["CMD", "/girard-relay", "--healthcheck"]
      interval: 30s
      timeout: 5s
      start_period: 5s
```

The relay serves plain HTTP. Hosts and devices need `wss://`, so put a TLS-terminating proxy in
front of it.

### Dokploy

Deploy the relay as a Compose service rather than an Application. Dokploy runs Applications as
Swarm services, which have no read-only option, and Compose keeps `read_only: true`.

1. **Create the service.** In a project, choose *Create Service → Compose*, then *Provider → Raw*,
   and paste:

   ```yaml
   services:
     relay:
       image: ghcr.io/uxsoft/girard-relay:latest
       pull_policy: always
       restart: unless-stopped
       read_only: true
       environment:
         RUST_LOG: ${RUST_LOG:-info}
         RELAY_TRUST_PROXY: "1"
       healthcheck:
         test: ["CMD", "/girard-relay", "--healthcheck"]
         interval: 30s
         timeout: 5s
         start_period: 5s
   ```

   It has no `ports:`. Traefik reaches the container over Dokploy's network, so nothing is published
   on the host. `pull_policy: always` makes a redeploy fetch the newest `:latest`; without it the
   server keeps the one it has. Pin a version (`:<version>`) instead of `:latest` if you want
   upgrades to be deliberate.
2. **Environment.** For settings beyond the defaults, add them to `environment:` as
   `RELAY_MAX_HOSTS: ${RELAY_MAX_HOSTS}` and set the values in the *Environment* tab. The table
   below lists every setting. An empty value for a required setting stops the relay at startup, as
   does an unset one. Write required ones as `${NAME:?set it in the Environment tab}`: the
   deployment then fails while the old container still runs.
3. **Push.** To forward pushes to a service that holds the app's key, set
   `RELAY_APNS_MODE=forward`, `RELAY_APNS_FORWARD_URL` (its `…/v1/push`) and
   `RELAY_APNS_FORWARD_SECRET`. To push with your own key, `direct` mode reads an APNs
   auth key (`AuthKey_XXXXXXXXXX.p8`) from a file. Create it in the Apple Developer portal under
   *Keys* with *Apple Push Notifications service* enabled; an App Store Connect API key has the
   same file name but APNs refuses it. To provide it, go to
   *Advanced → Mounts → Add Mount → File Mount* with path `apns.p8`, and add these lines to the
   service:

   ```yaml
   volumes:
     - type: bind
       source: ../files/apns.p8
       target: /run/secrets/apns.p8
       read_only: true
       bind:
         create_host_path: false
   ```

   Dokploy keeps file mounts in the service's `files` folder, which the compose file sees as
   `../files`. `create_host_path: false` fails the deployment when the file isn't there; Docker
   would otherwise mount an empty folder in its place. Then set `RELAY_APNS_MODE=direct`, `RELAY_APNS_KEY_FILE=/run/secrets/apns.p8`,
   `RELAY_APNS_KEY_ID`, `RELAY_APNS_TEAM_ID` and `RELAY_APNS_TOPIC`. The key stays out of the
   environment and the image. Also set `RELAY_PUSH_SECRET` to let other relays forward pushes
   through this one.
4. **Domain and HTTPS.** In the *Domains* tab, add a domain with these settings:
   - *Service* `relay`
   - *Host* `relay.example.com`, with its DNS A/AAAA record pointing at the server
   - *Path* `/`
   - *Container Port* `8080`
   - *HTTPS* on, with *Certificate Provider* Let's Encrypt

   Dokploy adds the Traefik labels and network for you.
5. **WebSockets.** Hosts dial `wss://relay.example.com/v1/host` and devices dial
   `/v1/connect/{host_id}`. Traefik forwards WebSocket upgrades on a plain HTTP router without
   extra configuration, so leave the router alone. Don't add buffering or compression
   middlewares to it. `RELAY_TRUST_PROXY=1` makes the relay count connections by the address
   Traefik appends to `X-Forwarded-For`. If the domain is proxied by Cloudflare (the orange cloud),
   set `RELAY_TRUST_PROXY=cloudflare`: with `1`, that address is Cloudflare's, and everyone on one
   Cloudflare edge shares the limits on connections and on forwarded pushes.
6. **Deploy**, then check it from outside: `curl https://relay.example.com/healthz`. The
   compose `healthcheck` shows the container as healthy in Dokploy's view and on
   `docker ps`. Point an uptime monitor at the same URL to be told when it goes down.

### The deployed relay

`wss://girard.uxsoft.app` is the Compose service `relay` in the Dokploy project `Girard`, behind
Cloudflare's proxy. Dokploy deploys it from this repository; GitHub Actions has no part in it:

1. A push to `master` changes something the image is built from. The service's *Watch Paths* list
   the same files as [`.dockerignore`](../.dockerignore): `crates/relay/**`,
   `crates/remote_protocol/**`, `Cargo.toml` and `Cargo.lock`, and `.dockerignore` itself. Change
   them together.
2. GitHub tells Dokploy through Dokploy's GitHub App, as for any push.
3. Dokploy pulls `master`, builds [`crates/relay/Dockerfile`](../crates/relay/Dockerfile) on the
   server and replaces the container, as [`crates/relay/compose.yaml`](../crates/relay/compose.yaml)
   says. Every socket drops, and hosts and devices reconnect by themselves. If the build fails, or
   the key file or a required variable is missing, the old container keeps running.

Every release bumps the version in `Cargo.toml` and `Cargo.lock`, so it redeploys the relay too, and
`/healthz` reports the latest release. A push to `master` that changes the relay therefore deploys
twice: once for the change and once for its version bump. Dokploy names each deployment after its
commit. To roll back, revert the change on `master`: whatever file it touched to get deployed, the
revert touches too. The image `release.yml` publishes is for relays people host themselves; this one
doesn't use it.

[`compose.yaml`](../crates/relay/compose.yaml) is the setup above with the image built instead of
pulled, push turned on and Cloudflare trusted. Keep the two alike otherwise. `RUST_LOG` can be set in
the *Environment* tab without a commit.

It pushes `direct` to production APNs. The key is the service's file mount `apns.p8`, and its key id
and team id are in the *Environment* tab. Development builds of the iOS app register with sandbox
APNs, so they get no pushes from it.

### Settings

| Variable | Default | Meaning |
|---|---|---|
| `RELAY_BIND` | `0.0.0.0:8080` | listen address |
| `RELAY_APNS_MODE` | `off` | `off`, `direct` or `forward` |
| `RELAY_APNS_KEY_FILE`, `RELAY_APNS_KEY_ID`, `RELAY_APNS_TEAM_ID`, `RELAY_APNS_TOPIC`, `RELAY_APNS_SANDBOX` | — | `direct` mode; mount the `.p8` as a file secret |
| `RELAY_APNS_URL` | Apple's server | `direct` mode: another APNs base URL, for tests or an egress proxy |
| `RELAY_APNS_FORWARD_URL`, `RELAY_APNS_FORWARD_SECRET` | — | `forward` mode: the other service's `POST /v1/push` URL and its bearer secret |
| `RELAY_PUSH_SECRET` | — | serve `POST /v1/push` for other relays, behind this bearer secret |
| `RELAY_MAX_PUSHES_PER_HOST_MINUTE`, `RELAY_MAX_FORWARDED_PUSHES_PER_IP_MINUTE` | 60, 600 | push limits |
| `RELAY_MAX_HOSTS`, `RELAY_MAX_CHANNELS_PER_HOST`, `RELAY_MAX_CONNECTS_PER_IP_MINUTE`, `RELAY_AUTH_TIMEOUT_SECS` | 1000, 16, 30, 10 | limits |
| `RELAY_PING_SECS`, `RELAY_IDLE_TIMEOUT_SECS` | 30, 75 | ping interval; how long a silent socket stays open (must be longer than the ping interval) |
| `RELAY_WRITE_TIMEOUT_SECS` | 10 | how long a socket may take to accept a frame before it is dropped |
| `RELAY_TRUST_PROXY` | off | `1` (or `true`, `yes`, `on`): count connections by the last `X-Forwarded-For` hop, which Traefik adds. `cloudflare`: the same, but take the client from `CF-Connecting-IP` when that hop is Cloudflare. Other values are an error |
| `RUST_LOG` | `info` | log filter |
