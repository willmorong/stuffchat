# Activities: proposed API and modular design

Status: stage 1 (common lifecycle and Paint) is implemented. Pong, player slots,
input/signaling, and SNES remain proposed follow-up stages.

Activities are shared experiences attached to a live voice call. The MVP has one
active activity per call, a native activity panel, and three built-in modules:
Paint, Pong, and SNES. Starting another activity requires stopping the current one.
SharePlay can continue alongside it.

Keep the common layer responsible for lifetime, authorization, snapshots, input,
and exclusive player slots. Each activity owns its payloads and behavior. Use the
existing authenticated `/ws` connection for control and state, and WebRTC only for
SNES output. No new HTTP API, database tables, iframes, plugin SDK, CRDT, or general
shared-object framework is needed for the MVP.

## Lifetime and participation

- On the first `JoinVoice` into an empty channel, assign a new `call_id` (UUID).
  A channel identifies a room; `call_id` identifies this particular call lifetime.
- An activity gets a new `activity_id` (UUID). Store it in memory under that call.
  Explicit stop, the last voice session leaving, or server restart destroys it.
- Everyone in the call receives the current activity and may open its panel.
  Paint allows everyone to draw. Pong and SNES start participants as spectators;
  playing requires claiming a slot. Closing the panel releases local controls,
  but does not stop the activity or leave the call.
- Any current call participant can start or stop an activity. SNES runtime
  commands are restricted to its host. No new permission bit or activity roster.
- Slots belong to `(user_id, session_id)`, using the existing WebSocket session
  identity. One session can hold at most one slot; claiming a second requires
  releasing the first. Each claim gets a fresh `lease_id`. This prevents old input
  from controlling a newly claimed slot.
- Leave, disconnect, and permission-driven removal immediately release that
  session's slots and neutralize its input. Other sessions of the same user remain
  independent. Reconnect creates a new session and requires reclaiming a slot.
- If others keep the call alive, reconnect receives its current snapshot after
  `join_call` succeeds. If everyone disconnected, reconnect creates a new call.
  There is no reconnect grace period or activity restoration in this MVP.
- SNES ends when its host session leaves, disconnects, or reports runtime failure.
  Paint and Pong survive their starter leaving while the call remains occupied.

## Common WebSocket API

The server sends `activity_state` after accepting `join_call`, including when no
activity exists. The join snapshot also carries `joined: true`, so the client can
distinguish its accepted join from queued updates for an earlier call.
All client activity messages carry `channel_id` and `call_id`.
Except `start` and `sync`, they also require `activity_id`. Derive the sender's
user/session from the authenticated socket; never accept a caller-supplied sender.

### Client messages

| Type | Additional fields | Purpose |
| --- | --- | --- |
| `activity_command` | `request_id`, `op`, `data` | Lifecycle, slot claims, and reliable activity-specific changes. |
| `activity_input` | `activity_id`, `slot`, `lease_id`, `seq`, `data` | Frequent full input samples; no success reply per sample. |
| `activity_signal` | `activity_id`, `to_session_id`, `data` | SNES-only SDP/ICE signaling between host and viewers. |

`data` is a JSON object, validated by the selected module. Use namespaced
activity commands, not arbitrary state replacement or JSON patches.

| Command `op` | `data` | Rule |
| --- | --- | --- |
| `start` | `{ "kind": "paint" \| "pong" \| "snes", "config": {} }` | Require an empty activity slot; resolve concurrent starts atomically. |
| `stop` | `{}` | Stop this activity and send `active: null`. |
| `sync` | `{}` | Return a full snapshot to the requester; `activity_id` omitted. |
| `claim` | `{ "slot": "left" }` | Atomic exclusive claim of a module-defined slot; already holding it is a no-op. |
| `release` | `{ "slot": "left", "lease_id": "..." }` | Release only the sender's matching claim; repeated release is a no-op. |
| Module command | Module-defined | Examples: `paint.stroke`, `pong.reset`, `snes.ready`. |

```json
{
  "type": "activity_command",
  "channel_id": "channel-uuid",
  "call_id": "call-uuid",
  "request_id": "request-uuid",
  "op": "start",
  "data": { "kind": "pong", "config": {} }
}
```

### Server messages

Every message includes `channel_id` and `call_id`. State messages carry the
activity ID inside `active`; events and signals carry `activity_id` at the top
level. Results carry the requested activity ID when one was supplied. An ending
call may send `activity_state` with its old `call_id` and `active: null`; local
call teardown must work without receiving it.

| Type | Additional fields | Delivery |
| --- | --- | --- |
| `activity_state` | `active: ActivitySnapshot \| null` | Full state on call join, sync, start, stop, slot changes, and module snapshots. |
| `activity_event` | `name`, `data`; revisions for state changes | Paint deltas to call sessions, or transient SNES input only to the host. |
| `activity_result` | `request_id`, `ok`, `error` on failure | Command result to requester; also used for rejected input/signaling, without `request_id`. |
| `activity_signal` | `from_session_id`, `to_session_id`, `data` | Validated signaling to exactly one target socket. |

A full snapshot contains the common metadata and a module-owned `state`:

```json
{
  "type": "activity_state",
  "channel_id": "channel-uuid",
  "call_id": "call-uuid",
  "active": {
    "activity_id": "activity-uuid",
    "kind": "pong",
    "started_by": { "user_id": "user-uuid", "session_id": "session-uuid" },
    "host": null,
    "revision": 12,
    "slots": {
      "left": { "user_id": "user-uuid", "session_id": "session-uuid", "lease_id": "lease-uuid" },
      "right": null
    },
    "state": {
      "status": "waiting",
      "tick": 0,
      "ball": { "x": 0.5, "y": 0.5, "vx": 0.0, "vy": 0.0 },
      "paddles": { "left": 0.5, "right": 0.5 },
      "score": { "left": 0, "right": 0 }
    }
  }
}
```

`host` is `{user_id, session_id}` only for SNES. Paint has `slots: {}`.
Command success means accepted by the server; canonical changes arrive in a state
or event message. Publish the change before its success result. `sync` publishes
only to the requester. A failed command changes no state.

Use stable error codes: `not_in_call`, `forbidden`, `stale_call`,
`activity_not_found`, `activity_active`, `unknown_kind`, `invalid_payload`,
`slot_taken`, `not_slot_owner`, `not_host`, `rate_limited`, and `limit_reached`.
An error object is `{ "code": "slot_taken", "message": "Left player is occupied" }`.
`request_id` correlates results; it is not an exactly-once guarantee. Do not
automatically replay commands after reconnect or an uncertain response; sync first.

### Ordering, authorization, and limits

- Check readable channel membership and `PERM_JOIN_VOICE` in `WsSession`, then
  check actual `(user_id, session_id)` voice membership and IDs in `ChatServer`
  immediately before dispatch. A permitted channel reader outside the call cannot
  operate or receive an activity.
- Send activity state/events to voice sessions directly. Existing channel
  `Broadcast` targets channel subscribers and is not the activity delivery path.
- Increment `revision` for published canonical changes, including slot changes.
  Full snapshots may skip revisions. Paint deltas carry `base_revision` and
  `revision`; apply only when the base matches, otherwise request `sync`.
  Ignore older snapshots and events/signals for a different call/activity. A full
  snapshot can introduce a new activity; `active: null` disposes the current
  instance. Accept a new call ID only from the snapshot following an accepted
  local `join_call`. Start/stop messages are ordered on each socket.
- Input `seq` increases per lease, starting at 1. Ignore duplicates or older input;
  accept only the current slot owner/lease. Input is a complete axis/button state,
  not key-down/key-up edges. Input samples do not advance snapshot revisions.
- Send input on change and every 100 ms while controlling, at most 30 samples/s.
  Neutralize after 500 ms without valid input, on release, and on disconnect.
  The frontend sends neutral input on blur or panel close. SNES host also applies
  a local 500 ms watchdog, so losing the server link cannot leave buttons held.
- Initial limits: 16 KiB per incoming activity message; 60 commands/s and 30
  inputs/s per session; 30 signaling messages/s per session, with bounded burst
  allowance for ICE. Bound outbound queues; disconnect a persistently slow socket
  instead of retaining an unlimited backlog. Snapshot limits are module-specific.
  Allow outbound snapshots up to 2 MiB, including their envelope, for the bounded
  Paint document described below.

## Frontend modules

```text
frontend/modules/activities/
  index.js       # Static registry, panel, current instance, API facade
  paint.js       # World-coordinate strokes and local canvas rendering
  pong.js        # Paddle input and interpolated server snapshots
  snes.js        # Emulator adapter, controller input, canvas/video/audio UI
  media.js       # SNES host-to-viewer WebRTC connections and track cleanup
```

Use plain ES modules to match the current frontend. Each activity exports the same
small factory; TypeScript below only describes its interface:

```ts
type ActivityModule = {
  mount(root: HTMLElement, ctx: ActivityContext): {
    onState(snapshot: ActivitySnapshot): void;
    onEvent(event: ActivityEvent): void;
    dispose(): void;
  };
};

type ActivityContext = {
  self: { user_id: string; session_id: string };
  command(op: string, data: object): Promise<void>;
  input(slot: string, lease_id: string, data: object): void; // facade assigns seq
  media: ActivityMedia; // publish(stream), watch(host), dispose()
};
```

`index.js` uses a fixed registry with lazy imports. It owns IDs, revision checking,
pending requests, and input throttling; modules own their DOM, rendering, and
payload interpretation. The facade captures the current call/activity so modules
cannot accidentally send into a replacement activity. Wire handlers from
`socket.js`, and call the manager's cleanup from `voice.js` on local leave or
socket loss. On reconnect wait for the accepted call snapshot before mounting.
Guard asynchronous imports/emulator loading against a disposed instance.

Add one Activities button and one panel in `index.html`, with Start, Open, and
Stop controls. Render each module directly in that panel. Keep drawing tools,
controller claims, game audio, and spectator UI inside the selected module.
Dispose removes listeners, animation loops, pending local strokes, input timers,
media connections/tracks, audio nodes, and emulator resources. Hiding the panel
keeps shared state; the SNES host runtime continues while the host remains joined.

## Backend modules and integration

```text
src/activities/
  mod.rs         # Manager, in-memory call/activity records, enum dispatch
  protocol.rs    # Common wire types, snapshots, results, slot leases
  paint.rs       # Stroke validation, bounded document, delta/snapshot generation
  pong.rs        # Input validation, authoritative simulation and snapshots
  snes.rs        # Host metadata, controller claims, input relay, signaling checks
```

Add `ActivityManager` to `ChatServer`. Use a concrete enum (`Paint`, `Pong`,
`Snes`), with module methods for construction, command, input, snapshot, optional
tick, and session departure. Return outgoing messages/target sessions to the
manager; modules do not perform database access or reach into `ChatServer`.
One actor serializes all claims and commands; no mutexes or per-activity service
processes are needed. Add one periodic callback for active Pong games and input
timeouts. Use monotonic time for simulation and watchdogs; bound catch-up work.

`WsSession` parses common envelopes, performs permission checks, and forwards
authenticated sender identity. `ChatServer` supplies current voice membership,
dispatches to the manager, and sends resulting messages to call sessions. Create
call records in `JoinVoice`; centralize voice-session removal so `LeaveVoice`,
`Leave`, and socket shutdown perform the same activity cleanup exactly once.
Discard any delayed work whose call/activity IDs no longer match. Preserve the
existing SharePlay cleanup in that same call-end path.

## The three MVPs

| Activity | Authoritative state | Input/commands | Rendering/output |
| --- | --- | --- | --- |
| Paint | Server's ordered stroke document | Reliable `paint.stroke` chunks; `paint.clear` | Everyone renders canvas locally; pan/zoom stays local. |
| Pong | Server simulation, score, two paddle slots | `claim`/`release`, axis input, `pong.reset` | Everyone draws locally from full snapshots and interpolation. |
| SNES | Server host/slot metadata; host owns emulator runtime | Two controller slots, full button masks, host-ready/pause/reset commands | Host canvas; viewers receive live video and game audio over WebRTC. |

### Paint

Freehand pen, color/width, and independent pan/zoom on an unbounded logical plane.
Convert pointer positions to world coordinates; there is no giant shared bitmap
or shared viewport. `paint.stroke` data is
`{stroke_id, chunk_index, color, width, points: [[x,y], ...], done}`. Chunk 0
creates a stroke and fixes its style/author. Later chunks must come from that
session, use the next chunk index, and preserve the style; `done` closes it.
Validate finite coordinates and width, color format, and at most 256 points per
chunk. Finalize an unfinished stroke when its author leaves.

Apply each accepted chunk to the document and publish a `paint.stroke` event
with its base/new revision and validated data to everyone, including the author.
Draw optimistically in a separate local overlay; replace that chunk on canonical
echo and remove it on rejection. Full snapshots include the ordered strokes for
late joiners. `paint.clear` replaces the document with an empty snapshot.
Use stroke creation order for layering, redrawing affected visible strokes as
needed so interleaved chunks and a late-join snapshot produce the same picture.

Bound the document to 20,000 points and 1 MiB serialized state, whichever comes
first, including a bound on stroke count. Reject further growth with
`limit_reached`; clear frees capacity. The plane is infinite; retained content is
bounded. Defer undo, eraser, cursors, export, and persistence.

### Pong

Slots are `left` and `right`. Input is `{ "axis": -1 | 0 | 1 }`; clients never
submit paddle positions, ball positions, or scores. Run a fixed 60 Hz simulation
in `pong.rs` and publish full snapshots at 20 Hz. Clients interpolate between
snapshots; add prediction only if playtesting demonstrates a need.

Wait until both slots are claimed, then serve. Releasing a slot pauses the rally;
a new player restarts the serve while retaining scores. `pong.reset` clears the
score and restarts if both slots are occupied. First to 5 wins; no matchmaking,
AI opponent, rollback, tournaments, or ranking.

### SNES

The starting browser session is the fixed host. It chooses a ROM locally and
loads a pinned browser/WASM emulator core through a small adapter in `snes.js`.
ROM bytes and emulator memory remain in that browser; other participants need
only the output stream. Core selection is an implementation spike: it must expose
canvas output, audio routing, two controller states, pause/reset, and teardown.

Server state is `{status, game_label}`, with `loading`, `running`, or `paused`
status; it does not contain emulator RAM or video frames. Start uses config
`{game_label}`. The host sends `snes.ready` after loading; terminate on
`snes.failed` (`{message: string}`) or a 30-second readiness timeout. Only the host
may issue `snes.ready`, `snes.failed`, `snes.pause` (`{paused: boolean}`), or
`snes.reset`. Everyone can spectate or claim
`controller_1` / `controller_2`, including the host.

Controller input is `{buttons: integer}`. Define bits 0–11 as B, Y, Select,
Start, Up, Down, Left, Right, A, X, L, R; reject other bits. Server validates the
claim, then sends `activity_event` with `name: "snes.input"` and
`data: {slot, lease_id, seq, buttons}` only to the host. This transient event has
no revision. Slot state reaches the host before associated input, and release
neutralizes its controller. Host controls also go through this validated path.

Proposed media path: capture the host canvas into a `MediaStream`, route emulator
audio into a media-stream destination, and publish its video/audio tracks to each
viewer. The underlying browser APIs provide [canvas capture](https://developer.mozilla.org/en-US/docs/Web/API/HTMLCanvasElement/captureStream),
[audio stream output](https://developer.mozilla.org/en-US/docs/Web/API/AudioContext/createMediaStreamDestination),
and [WebRTC track publishing](https://developer.mozilla.org/en-US/docs/Web/API/RTCPeerConnection/addTrack).
Viewers render a native `<video>` with a Play/unmute control when required.

Use dedicated activity peer connections with the call's existing ICE
configuration. The current `voice.js` associates remote video with screen sharing;
separate activity connections avoid complicating that track routing. `media.js`
owns these connections and forwards only scoped `activity_signal` messages.
Allow signaling only between the recorded host session and another current call
session, with matching IDs; forbid arbitrary viewer-to-viewer signaling. The host
initiates offers when viewers join, queues ICE until remote descriptions exist,
and closes a viewer's connection when that session leaves. No WebRTC data channel
is required: MVP controller input uses the authenticated WebSocket relay.

This trades the server round trip on input and host upload per viewer for a small
implementation. Validate responsiveness and upload capacity with a few players.
Defer server-side emulation, SFU, controller data channels, host migration,
save states, multiplayer synchronization between emulator cores, and multitaps.

## Delivery plan and acceptance

1. **Common layer + Paint:** add call identity, manager/protocol, lifecycle hooks,
   activity panel/registry, and bounded stroke syncing. Verify two drawers,
   pan/zoom independence, late join, reconnect, clear, and call-end disposal.
2. **Pong:** add atomic slot claims, the input/watchdog path, simulation, and
   interpolation. Verify simultaneous claims, spectators, scoring, and neutral
   input after blur, release, socket loss, or a second session joining.
3. **SNES:** first prove the emulator adapter and canvas/audio streaming between
   two browsers; then connect controller claims and server input relay. Verify
   both controllers, late viewers, host loss, readiness failure, media cleanup,
   and coexistence with voice and screen sharing. Playtest latency before expanding.

For each stage, check that outsiders cannot receive state or issue commands,
old call/activity IDs and lease input are rejected, and a last-leave/new-join race
creates a fresh call without reviving previous state. Use backend tests for these
lifecycle/authorization/ordering invariants and browser integration checks for
the actual experiences. This delivery implements stage 1; the plan does not
require building all three at once.
