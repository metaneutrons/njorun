# HA management protocol v1 — simulator implementation

Extends the [Noise candidate](001-pairing-bootstrap.md). All commands travel on
HA's existing authenticated WebSocket. Its user authentication is necessary but
does not prove possession of a tablet's key. Static peer pins come from the
administrator-approved trusted enrollment handoff. The simulator qualification
uses a local development handoff, not a browser/USB bootstrap implementation.

## Enrollment and session

| Command | Required fields beyond HA `id`/`type` | Result |
| --- | --- | --- |
| `njorun/enroll` | `tablet_id`, `name`, `profile_id`, `tablet_public_key`, `capabilities`, `expected_revision` | Pending `binding_id`, `ha_public_key`, revision |
| `njorun/session_start` | `protocol: 1`, `binding_id` | Connection-bound `session_id`, fresh 32-byte `context`, expiry |
| `njorun/session_handshake` | `session_id`, `frame` | Noise responder `frame` |
| `njorun/session_subscribe` | `session_id`, encrypted confirmation `frame` | HA subscription and encrypted configuration events |
| `njorun/session_frame` | `session_id`, encrypted applied-ack `frame` | Processing result |

Public keys, contexts and complete Noise frames use standard padded base64.
Handshake plaintext is empty (96-byte first flight, 48-byte response).
The first encrypted message is exactly `{type: "confirm", protocol: 1,
binding_id, session_id}` plus the optional `capabilities` of the
[refresh](#capability-refresh). Only then can the pending binding activate and its
subscription receive configuration. Failed peer proof, stale contexts, other
connections, malformed messages and replay must be rejected. Reconnect always
performs a fresh handshake with retained static pins.
A tablet restarted by a power cycle or reset leaves its old socket open on HA's
side until it times out. `session_start` therefore does not refuse a tablet that
already has a session; at most three sessions per tablet may be between
`session_start` and their confirmation, the oldest being closed first. Only when
a new session's encrypted confirmation proves the tablet key does it replace the
tablet's older sessions, which are closed without a close event; a failed proof
leaves the live session untouched.

HA sends encrypted `{type: "configuration", operation_id, revision, settings,
log_sink, expires_at}` event payloads inside `{frame: "…"}`. Expiry is integer Unix
seconds. `log_sink` is the installation-wide remote logging option (decision D1): empty
for off, else an `http(s)` URL of a Grafana Loki server without credentials, query or
fragment, at most 256 characters. It is not part of `settings` and not acknowledged; the
tablet stores it and applies it at once. A message without `log_sink` (an older
integration) leaves the stored value as it is. Changing the option gives every tablet a
new revision, so it is sent again.
The tablet independently validates supported values and revision, persists the
candidate, applies the UI/runtime change and returns encrypted
`{type: "applied", operation_id, revision, settings}`. Sending a desired setting
is not evidence that it was applied. Standard HA result IDs and operation IDs
serve different purposes and must not be confused.
Operation IDs must be nonempty strings of at most 128 UTF-8 bytes, without
control characters, and are validated before persistence. HA emits UUID hex IDs.
The host publishes the configuration-derived dashboard before its settings
event; the latter permits the UI acknowledgement after rendering both changes.
If atomic replacement succeeds but directory sync fails, the visible candidate
becomes the in-memory state, while no applied acknowledgement is emitted. A
subsequent durable retry is required before acknowledging that revision.

**Refusals (plan 006, O4).** A tablet that does not apply a configuration answers with an
encrypted `{type: "rejected", operation_id, revision, reason}` in `njorun/session_frame`, like
`applied`. `reason` is `malformed`, `expired`, `stale` (older than what is applied, or the same
revision with other values), `invalid` (a value the tablet does not support) or `storage` (the
valid configuration could not be stored). The tablet answers only when `operation_id` and
`revision` could be read, because HA could not match the answer otherwise, and only on a
session whose `njorun/session_subscribe` result carries `refusals: true`. An integration
without this change omits the flag, so a newer tablet sends nothing it would close the session
for. HA matches a refusal to the pending operation of that session and tablet, as it does an
`applied`; a refusal for anything else is an error. It never changes the applied state. HA
shows the reason as a repair issue (`configuration_<reason>`) that the next `applied` of the
tablet clears. HA does not send the same revision again by itself; changing a setting for the
tablet creates a new one.

## Capability refresh

Decision D8 of [plan 003](../plans/003-d1001-ha-management.md). The `confirm`
message may carry `capabilities`, the same object as in `njorun/announce` (schema
of `validate_capabilities`: `orientations`, `brightness`, optionally `live`,
`ota`, `network`, `audio` and boolean `camera_motion`). `camera_motion: true` is the gate
for the camera motion switch and sensitivity number; absent or false means HA
does not expose them. Because it is inside the encrypted frame, the tablet key proven in the
handshake authenticates it. An older firmware omits the field; HA then keeps the
stored capabilities. The [fixture](../../protocol/fixtures/confirm-messages.json)
pins accepted and rejected shapes for Rust and Python.

HA acts on the field before it computes the offered live parts and the `ota`
flag of the subscribe result:

1. Invalid capabilities close the session like any malformed confirmation.
2. Equal to the stored ones: nothing changes.
3. Different: HA checks that every effective setting of the tablet (profile
   settings with overrides) is valid under them. If so it stores them with the
   configuration in one atomic write and raises the configuration revision and the
   tablet's revision as for any change. It then creates or removes the entities
   that depend on capabilities and offers the parts it implements (`wake`,
   `backlight`, `telemetry`, `audio`; a tablet cannot claim any other).
4. If a setting would become invalid, HA keeps the old capabilities and the
   session, logs a warning and raises a repair issue naming the tablet. The
   issue clears when a later confirmation reports capabilities that fit or the
   capabilities are unchanged.

`njorun/announce` is unchanged: a re-announcement with different capabilities is
refused until resolved.

## Announcement and approval (interim pairing)

Until the browser/USB ceremony exists, a tablet pairs through decision D3 of
[plan 003](../plans/003-d1001-ha-management.md). It is interim and does not
satisfy M2H-A9 or A10.

| Command | Required fields beyond HA `id`/`type` | Result |
| --- | --- | --- |
| `njorun/announce` | `protocol: 1`, `tablet_id`, `name`, `tablet_public_key`, `capabilities` | `{status: "pending", code}`, `{status: "approved", binding_id, ha_public_key}` or `{status: "conflict"}` |

Any signed-in HA user may announce; it needs no administrator. The integration
keeps announcements in memory only (at most 16, ten minutes each), so the
tablet repeats it every ten seconds while waiting. An administrator approves a
waiting tablet on the **Discovered** card the integration starts for it
(Settings → Devices & services), choosing a profile when more than one exists
and confirming that the six-digit code on the tablet matches the one shown.
The card disappears when the tablet is approved or stops announcing. Approval runs the normal enrollment (`njorun/enroll` semantics)
with the announced key and capabilities. The next announcement returns
`approved` with the binding; the tablet stores it and starts a session, whose
Noise handshake proves it holds the announced key.

The comparison code is the first four bytes of
SHA-256(`njorun/compare` ‖ 0x01 ‖ tablet public key), read big-endian, modulo
1,000,000, written as six digits; [comparison-code.json](../../protocol/fixtures/comparison-code.json)
pins it for the Rust and Python tests. The tablet checks a `pending` code
against its own. The code covers the tablet key only, because HA's key for a
binding is created at approval. It protects against an announcement with
another key under the same tablet ID: its code differs from the one on the
tablet's screen. An announced ID that is paired with another key returns
`conflict`; the administrator removes or replaces that tablet first. Learning
a binding ID grants nothing without the tablet's private key.

While waiting, the D1001 shows a full-screen approval page in the style of the
first-run screens: the steps to take in Home Assistant, the six-digit code in
large type, a language switch and a waiting indicator. An ID conflict has its own
page with the steps to remove the old tablet. The page disappears when the
session opens. Without the integration, `njorun/announce` fails with
`unknown_command` and the dashboard keeps working; its status line says the
integration is missing.

### Announcing without sign-in, access and grant

Plan [004](../plans/004-tablet-first-pairing.md) lets a tablet announce itself
without a Home Assistant account. The WebSocket command above stays for tablets that
already announce that way and runs the same code.

`POST /api/njorun/announce` takes the fields of `njorun/announce` as one JSON
object (`protocol`, `tablet_id`, `name`, `tablet_public_key`, `capabilities`, and
optionally `need_grant`, a boolean, and `theme`, the one the user chose on the first
start: `light`, `dark` or `automatic`; Home Assistant offers it as the tablet's starting
theme at approval, plan [006](../plans/006-network-and-theme.md) N1) and answers with the same results. The statuses
are in the plan: 200 with `pending`, `approved` or `conflict`, 400 for malformed
input, 404 when the integration is not installed, 429 with `Retry-After` when an
address sends more than 60 requests a minute, and 503 when 16 tablets are already
waiting or the integration is unloading. The body is limited to 16 KiB and must be
`application/json`. The endpoint needs no sign-in, so the limits and the code
comparison are what protect it; nothing it receives is trusted before an
administrator approves the tablet.

At approval Home Assistant creates one user for the tablet (named `Tablet` and the
tablet's name, in the group `system-users`, `local_only`) and one refresh token of the
normal type with the `client_id` `https://github.com/metaneutrons/njorun`. The
approval step asks for the tablet's name, a suggestion made of the model and the end
of its ID (`D1001 f3e281`, without the brand, because Home Assistant shows the
manufacturer next to the device), and offers the shared profiles and a new profile for
this tablet only, named after it. The name gives the device and the start of its entity
IDs, so it is chosen there and not renamed later. The binding stores the user and token
IDs, not the token.

The answer to an announcement of an approved tablet carries `grant`: the base64 of one
`Noise_N_25519_ChaChaPoly_SHA256` message from Home Assistant, with a fresh ephemeral
key, to the tablet's static key. The prologue is `njorun/grant`, `0x01` and the
binding ID. The payload is the JSON `{"refresh_token", "client_id"}`; the tablet
refreshes its access token with exactly that `client_id`. The grant is repeated until
the binding's first confirmed session. After that an announcement with `need_grant`
true gets one again, and creates new access only when the old user or token is gone.
A working token is never replaced because of an announcement.
[grant.json](../../protocol/fixtures/grant.json) pins a grant for the Rust and Python
tests; its private keys are given as seed texts (SHA-256 of the text).

Removing a tablet, revoking its binding or removing the integration removes the
user, and with it the refresh token.

## Live commands and telemetry

Decision D6 of [plan 003](../plans/003-d1001-ha-management.md). Three more
encrypted message types use the existing session. `command` travels on the
subscription like a configuration event; `command_result` and `telemetry` travel
in `njorun/session_frame` like `applied`. They are live state: nothing here is
persisted by HA, acknowledged by a revision or replayed after a reconnect.
The [fixture](../../protocol/fixtures/live-messages.json) pins accepted and
rejected messages for the Rust and Python tests.

| Message | From | Fields |
| --- | --- | --- |
| `command` | HA | `command_id`, `name`, `value`, `expires_at` |
| `command_result` | tablet | `command_id`, `ok`, `reason` |
| `telemetry` | tablet | `firmware_version`, `uptime_s`, `rssi_dbm`, `free_heap`, `reset_reason`, `backlight`, optional `audio` |

Each message has exactly these fields plus `type`; others are rejected. `downgrade` is
optional and a boolean; a missing one means `false`.

**Commands.** `command_id` follows the operation ID rules and is a fresh UUID hex
from HA. `expires_at` is integer Unix seconds, ten seconds after sending. `name`
is `wake` (`value` is `null`: leave idle or screensaver as a touch would, without
a touch), `backlight` (`value` is `{on, brightness}`, `on` boolean, `brightness`
an optional integer from 0 to 100, where an absent value keeps the current level;
`on: false` is the manual-off of the blueprint), or `audio`. Audio values use one
strict `operation`: `set_output`, `set_volume`, `set_muted`, `set_input`,
`set_input_gain`, `doorbell`, `emergency_start`, `stop`, `emergency_stop`,
`stream_start` or `stream_stop`. A stream start carries only an endpoint host,
port, 32-byte hex session key and the mode `media`, `announcement`, `assist` or
`intercom`; no PCM, media URL or bearer token crosses the management session.
The tablet validates the whole
message before acting. It answers every command with one `command_result`:
`ok: true` with `reason: null`, or `ok: false` with `reason` one of `expired`,
`duplicate`, `unsupported`, `invalid` or `failed`. A command whose `command_id`
the tablet has seen on this session (it keeps the last 16) is `duplicate` and
does nothing. A command after `expires_at` is `expired` and does nothing. A
command that does not parse far enough to yield a `command_id` is dropped.
`ok: true` means the tablet carried it out; the resulting state arrives as
telemetry.

HA sends a command only on a live session and never queues one. Without a
session the entity service fails at once. HA accepts a `command_result` only for
a command it sent on that session and has not yet resolved, within 15 seconds;
any other result is a protocol error that closes the session like a bad
acknowledgement. When the session ends, unresolved commands fail. A reconnect
does not resend them. At most four commands wait for a result per session. After
`ok: true` for `backlight`, HA shows the commanded state until the next telemetry
replaces it.

**Telemetry.** `firmware_version` is a string of at most 32 characters,
`uptime_s` and `free_heap` (bytes) are integers from 0 to 4294967295, `rssi_dbm`
is an integer from -127 to 0 or `null` without a Wi-Fi link, `reset_reason` is
one of `power_on`, `software`, `panic`, `watchdog`, `brownout`, `deep_sleep`,
`external` or `unknown`, and `backlight` is `{on, brightness}` with the actual
level from 0 to 100. Optional `audio` reports the hardware gates, output volume,
input gain and focus owner (`idle`, `media`, `assist`, `doorbell`, `intercom` or
`emergency`). Telemetry contains no identifiers, addresses, keys, tokens
or log text. A message is at most 512 bytes of JSON. The tablet sends one right
after the session is confirmed, whenever the backlight changes (also after a
command, a touch wake or an idle change), when the signal moves by 6 dB or more,
and otherwise every 60 seconds; at most one message every 5 seconds. HA keeps
only the latest telemetry in memory and discards it with the session.

**Gating and negotiation.** The tablet's capabilities carry an optional `live`
list of the supported parts: `wake`, `backlight`, `telemetry` and `audio` (`backlight`
implies a brightness actuator). A missing list means none; existing enrollments
keep it empty until the tablet is approved again, like D4. HA answers
`njorun/session_subscribe` with `{session_id, live}`, where `live` lists the
parts that the tablet reported and this integration implements. An integration
without D6 omits `live`, which means none. The tablet sends no `telemetry` and
`command_result` unless `live` lists the part, and answers a command for another
part with `unsupported`. This keeps a newer tablet from sending frames that an
older integration would treat as a violation and close the session for. HA
creates the Wake now button, the Backlight light, diagnostic sensors and the
capability-gated audio entities only for the parts in `live` and sends only those commands.

**Binary audio transport.** High-rate media never uses this JSON protocol. For each
stream HA binds a fresh UDP endpoint, generates a random 32-byte key and sends both in the
encrypted `stream_start`. Packets have magic `NJA1`, a type, a monotonically increasing
32-bit sequence, a maximum 1,280-byte payload and a 16-byte truncated HMAC-SHA256 tag.
The first authenticated packet pins the peer. Queues are bounded; stale conversational
input is dropped rather than growing memory. `END`, disconnect, preemption or
`stream_stop` destroys the ephemeral endpoint and key. Media and announcements are
output-only; Assist and intercom require the independently enabled microphone privacy
switch. The firmware boots with microphone capture disabled.

**Door intercom control.** A profile may select exactly one `camera.*` entity through
`intercom_camera`; an empty value disables talkback. The tablet's authenticated Home
Assistant WebSocket uses `njorun/intercom/start`, `njorun/intercom/stop` and
`njorun/intercom/status`, each with its own `tablet_id`. A normal user may address only the
tablet bound to that user; an administrator may address any configured tablet. Results expose
only `state` (`idle`, `starting`, `active`, `stopping` or `error`), the selected camera entity
ID and a bounded error message. Signalling, ICE data, PCM keys and media never appear in a
result.

Start returns `starting` before negotiation so that the tablet's single Home Assistant
WebSocket remains free to receive the encrypted `stream_start` command. The tablet polls
status while starting or stopping. The integration first requires the tablet's duplex-audio
capability and the camera's current `two_way_audio` capability, then negotiates through Home
Assistant 2026.11's public camera WebRTC entity API. `two_way_audio` is still a Labs-preview
capability in that Home Assistant release; its absence is a hard refusal, not a private
go2rtc fallback. Stop and integration unload close WebRTC, UDP, the temporary microphone
gate and all background tasks idempotently.

**Live camera video.** A tablet first probes `njorun/video/support`. The optional
`video` live part is advertised only to an integration that answers positively,
and is negotiated for that session without persisting a new capability.
`njorun/video/start` authenticates the tablet and checks read permission for the
requested camera. It takes a nonzero `request_id`, a camera entity ID and a
`talkback` flag. With talkback enabled only the configured intercom camera may
be selected, and its existing peer supplies the video track. The start reply
contains no key or URL. The Noise `video` command carries only `request_id`,
`host`, `port`, and a fresh 32-byte key encoded as hex. The panel accepts it
only while it is expecting that request. `njorun/video/stop` closes the
matching request. Heartbeat timeout is the fallback for a lost stop.

Video UDP datagrams have a 13-byte header in network order: `NJV1`, one-byte
kind, four-byte counter, two-byte fragment index and two-byte fragment count.
The authenticated header is followed by the ChaCha20-Poly1305 ciphertext and
16-byte tag. The nonce is the magic, kind, counter, index and one zero byte.
Kind 1 is an empty authenticated heartbeat with a strictly increasing counter
and zero index/count. Kind 2 carries a JPEG fragment. Its counter identifies the
frame, and all but its last fragment are 1,100 bytes. The receiver keeps only
the newest frame and rejects invalid, forged, duplicate and obsolete fragments.
A JPEG is capped at 48 fragments, 640×480, and six frames per second.

**Separation from settings.** The backlight command changes the live display
state and nothing else. It does not write the `brightness` setting, a profile,
an override or a revision, and the configuration state is not acknowledged by it.
After a restart and after the tablet applies any configuration, the display
returns to the `brightness` setting and the next telemetry reports it.

## Panel notifications

The optional live part `notifications` enables `notify` and `dismiss_notification` commands.
They use the same authenticated `command` envelope, ten-second delivery expiry, duplicate
checks and `command_result` response as the other live commands. No notification is queued
while a tablet is offline or replayed after reconnect. The simulator advertises this part;
physical firmware must implement its UI adapter before advertising it. Older integrations
do not recognize the new capability vocabulary and must be upgraded with the simulator.

`notify` has the exact value shape:

```json
{"id":"water.utility","title":"Water detected","message":"Check the washing machine.","severity":"alarm","timeout_s":0}
```

IDs are 1–64 ASCII letters/digits or `_.:-`, scoped to Home Assistant separately from local
system notices. Titles are nonblank, at most 128 UTF-8 bytes, without control characters.
Messages are nonblank, at most 1024 UTF-8 bytes; line feeds are the only allowed controls.
Severity is `info`, `success`, `warning`, `error` or `alarm`. Timeout is an integer from
0 to 86400 seconds, measured from admission on the panel; zero persists until removal or
process restart. `error` and `alarm` require zero. A new value for the same ID replaces its
content and reopens it; an identical repeat preserves both lifetime and read state.
`dismiss_notification` takes exactly `{"id":"water.utility"}` and removes that HA notice;
removing an unknown ID succeeds without changing anything.

The shared center retains at most 16 notices, including at most 12 from HA, reserving space
for local failures. Capacity exhaustion returns `command_result` with `ok: false` and
`reason: "failed"`. No alarm is silently evicted. The simulator responds with success only
after its UI center admits the operation; this is not a human read receipt. The headless
simulator admits to the same bounded model and reports the event on standard output.

Local connection and selection warnings use the same center, resolving when their condition
clears. The overlay never alters the card layout. Reading a notice hides its announcement
but retains it in the scrollable center until expiry/removal. Reading an alarm never calls
an HA disarm/reset service. A newly admitted or changed alarm wakes the simulator display;
no sound, critical-alert guarantee or automatic HA alarm-state subscription is implied.

HA exposes one `notify` entity per capable tablet. Standard `notify.send_message` creates an
info notice with a generated ID and a 60-second lifetime. The entity actions `njorun.notify`
and `njorun.dismiss_notification` expose the full keyed contract with HA's normal entity
control permissions and entity/device/area targeting. The target remains actionable while
offline so callers receive the explicit connection error. Capability withdrawal removes
the entity. Examples and local qualification are in [panel notifications](../notifications.md).

## Firmware install

Decision D7 of [plan 003](../plans/003-d1001-ha-management.md). HA has already
downloaded, verified and cached a signed image; the tablet pulls it from HA and
checks signature and digest itself. This section is the install protocol on the
Noise session. The download endpoint, the update entity and the manifest format
are separate. Four encrypted message types
use the existing session: `install` travels on the subscription like a
configuration event, the other three in `njorun/session_frame` like `applied`.
Like live commands they are transient: an `install` is never persisted by the
tablet before it is accepted, never queued by HA and never repeated after a
reconnect. The [fixture](../../protocol/fixtures/install-messages.json) pins
accepted and rejected shapes for the Rust and Python tests.

| Message | From | Fields |
| --- | --- | --- |
| `install` | HA | `install_id`, `version`, `channel`, `size`, `sha256`, `url`, `token`, `expires_at`, optional `downgrade` |
| `install_result` | tablet | `install_id`, `state`, `reason` |
| `install_progress` | tablet | `install_id`, `stage`, `done`, `total` |
| `install_outcome` | tablet | `install_id`, `state`, `version` |

Each message has exactly these fields plus `type`; others are rejected.

**Install.** `install_id` follows the operation ID rules and is a fresh UUID hex
from HA. `version` is the manifest version (at most 32 characters, no control
characters), `channel` is `stable` or `beta`, `size` is the byte size of the
application image (an integer from 1 to 4294967295) and `sha256` its digest as
64 lowercase hex digits, both as signed in the manifest. `url` is an absolute
`http(s)` URL of at most 512 characters without userinfo, query on the
authority or fragment, and `token` is a single-use download token of 32 to 128
characters from `A-Z a-z 0-9 _ -` (HA creates 32 random bytes as 43 characters
of unpadded URL-safe base64). `expires_at` is integer Unix seconds, five
minutes after sending; the token expires with it. `downgrade` is `true` only when an
administrator chose a version below the one that runs (see `incompatible`). The
[fixture](../../protocol/fixtures/install-messages.json) group `install_downgrade` pins
valid and invalid values; the groups HA's current parser reads do not contain the field. The tablet sends the token
only as `Authorization: Bearer` header, never in the URL, and never logs it.

**Checks and answer.** The tablet answers every well-formed `install` with one
`install_result`. It checks in this order and rejects at the first failure with
`state: "rejected"` and a `reason`:

| Order | `reason` | Condition |
| --- | --- | --- |
| 1 | `malformed` | A field is missing, unknown or out of range, or `url` is not on the origin of the HA connection (the token must not go to another host). |
| 2 | `duplicate` | The `install_id` was seen on this session (the last 16 are kept). |
| 3 | `expired` | `expires_at` has passed. |
| 4 | `busy` | Another install is in progress. |
| 5 | `incompatible` | The session did not negotiate `ota`, the version is not `major.minor.patch` with an optional suffix, it is below the firmware's anti-rollback floor, or its `major.minor.patch` is lower than the running one and `downgrade` is not `true`. A deliberate downgrade above the floor is allowed; the flag never lowers the floor. |
| 6 | `too_large` | `size` exceeds the inactive OTA slot, whose size the tablet reads from its partition table. |

Otherwise the answer is `state: "accepted"` with `reason: null` and the install
starts. A message that does not yield an `install_id` is dropped without an
answer. The ID of every well-formed install is remembered, also when it was
rejected, so HA retries with a fresh ID. Board ID, partition layout and
signature are not part of the message: the tablet checks them in the signed
manifest and the image header after the download. An install that fails after
`accepted` and before the reboot (download error, bad digest, bad signature,
wrong board, write error) leaves the running firmware untouched and ends with
`install_outcome` `rolled_back` and the running version, as the image never
became the running one.

**Download and verification.** The `url` of the message is the image itself,
`<origin>/api/njorun/firmware/<version>/<image name>`. The tablet pulls three files, each
with `Authorization: Bearer <token>` and without following a redirect: the image at `url`
and, in the same directory, `manifest.json` and `manifest.json.sig`. HA serves the bytes
it verified and cached, unchanged, and accepts the token for these requests until the
install ends. The tablet verifies the signature against its built-in keys
([protocol 003](003-firmware-manifest.md); the keys are in `protocol/release-keys.json` at
build time) and requires that the signed version, channel, image size and digest equal
those of the `install` message, that the last segment of `url` is the signed image name,
that the board and hardware revision it reports are in the manifest and that the
manifest's `partition_layout` and `partition_table_sha256` are those of the table it was
built with. It then streams the image into the inactive slot and checks size and SHA-256
while streaming. Only after both match and the image validates does it persist the
install record and switch the boot slot. While it downloads, the tablet does not service
the management session: events and telemetry wait, and the session stays open.

**Progress.** After `accepted` the tablet sends `install_progress` with `stage`
`download`, `verify`, `write` or `reboot` in this order (a stage may be
skipped on failure but never repeated or reversed). `total` is the image size
and `done` the bytes handled in this stage, from 0 to `total`; `reboot` has
`done` equal `total`. The tablet sends at most one message per second and stage,
plus the first message of each stage and the end of a stage (`done` equal
`total`). The firmware downloads and writes in one pass, so `download` counts the bytes
streamed into the slot, `verify` is the final digest check and image validation, and it
sends no `write` stage. HA ignores progress that arrives faster than that, drops progress for
an unknown or finished install and ends the session for a malformed message,
an unknown stage or a stage that moves backwards. Progress is not persisted.

**Outcome.** After the reboot the tablet reconciles: it reports `installed`
when the running image has the requested version and the new boot was
confirmed by the health check, and `rolled_back` otherwise, including an
unconfirmed boot and an install that failed before the reboot. It sends
exactly one `install_outcome` with `state` and the version that runs now, on the
first session after the boot (or on the current session when the install failed
without a reboot), and then forgets the install ID. The firmware persists the ID
and the requested version before it reboots for this.

**Confirmation.** A firmware that the bootloader starts for the first time after an install
marks itself valid only after it has opened a management session that Home Assistant
answered, and reports `installed` then. If no such session is open within five minutes of
the boot it asks the bootloader to return to the previous firmware, which reports
`rolled_back`. A firmware without an install record (flashed over USB) is not held to this.
The `ota` capability is reported only when the flashed partition table has two OTA slots.

**Session rules in HA.** HA sends an `install` only on a live session that
negotiated `ota`, never queues it and never resends it. At most one install per
tablet is open. HA accepts an `install_result` only for an `install` it sent on
that session and has not yet resolved, within 15 seconds; an unexpected result
is a protocol error that closes the session. `install_progress` and
`install_outcome` are accepted for an install that HA sent to this tablet and the
tablet accepted, until 30 minutes after `expires_at` (the reboot window), also
on a later session. An outcome for an unknown install (after an HA restart or
after the window) is logged and ignored; HA then reconciles from the version in
telemetry. Nothing is stored as applied on the HA side until the tablet reports
`installed` or `rolled_back`; `accepted` and progress are live state only. A
session that ends while an install is waiting for its result fails it; one that
ends after `accepted` keeps it open for the reboot window.

Two administrator-only WebSocket commands expose this to qualification and to the
future update entity: `njorun/install` (`tablet_id`, `version`, `channel`, `size`,
`sha256`, `url`, `token`; result `{install_id}` once accepted, else an error naming
the rejection reason) and `njorun/install_status` (`tablet_id`; result
`{install}` with `install_id`, `version`, `state`, `reason`, `stage`, `done`,
`total` and `reported_version`, never the URL or token). `state` is `sent`,
`accepted`, `rejected`, `installed` or `rolled_back`; a final state stays until the
next install.

**Negotiation.** The tablet's capabilities carry an optional
`ota: {board, hardware_revision, partition_layout}`. `board` is required and is
the board ID the tablet runs on; `hardware_revision` and `partition_layout` are
the revision ID and the layout ID the tablet was built with, as the manifest names
them. HA offers an update only when it knows all three (see
[Firmware updates in HA](#firmware-updates-in-ha)); a tablet that reports `board`
alone keeps the install protocol but gets no update offered. A missing `ota` means no install
support; existing enrollments keep it empty until the tablet is approved again,
like D4 and D6. HA answers `njorun/session_subscribe` with `{session_id, live,
ota}`, where `ota` is `true` when the tablet reported the capability and this
integration implements D7. An integration without D7 omits `ota`, which means
`false`. The tablet answers an `install` on a session without `ota` with
`incompatible` and sends none of the tablet messages; HA sends an `install`
only to a tablet whose reported board matches the board in the manifest.

## Network settings

Decisions N2, N5, N6, N7 and N9 of [plan 006](../plans/006-network-and-theme.md). Wi-Fi
credentials and the IP setup of an interface travel in a message of their own, because they
contain a secret, they are not entities, and they are acknowledged only after the tablet has
shown that it works with them. Two encrypted message types use the existing session:
`network` travels on the subscription like a configuration event, `network_result` in
`njorun/session_frame` like `applied`. The [fixture](../../protocol/fixtures/network-messages.json)
pins accepted and refused messages and the results for the Rust and Python tests; the values
themselves are pinned by [network-cases.json](../../protocol/fixtures/network-cases.json).

| Message | From | Fields |
| --- | --- | --- |
| `network` | HA | `operation_id`, `revision`, `expires_at`, and `wifi` and/or `ethernet` |
| `network_result` | tablet | `operation_id`, `revision`, `result`, `proof` or `reason`, `state` |

`wifi` is `{ssid, password, ip}` and `ethernet` is `{ip}`; `password` and `ip` may be absent
(an open network, DHCP). `ip` is `{mode}` with `mode` `dhcp`, or `{mode: "static", address,
prefix, gateway, dns}` with at most two DNS servers. An interface that is absent is left as it
is on the tablet. Each message has exactly these fields plus `type`; others are rejected.
`revision` is an integer from 1 to 4294967295 that HA raises whenever the values it would send
change, `expires_at` is Unix seconds, sixty seconds after sending.

**Gating and negotiation.** The tablet's capabilities carry an optional `network` list of the
interfaces it has (`wifi`, `ethernet`). HA answers `njorun/session_subscribe` with
`network: true` when the tablet reported the list and this integration implements the messages.
The tablet sends no `network_result` unless the session negotiated it, and HA sends a `network`
message only on such a session. HA offers only the interfaces the tablet reported. A tablet
approved before this has no list and gets no network messages.

**Checks on the tablet.** The tablet checks a `network` message in this order: shape and
identifiers (a failure here is answered only if `operation_id` and `revision` could be read),
expiry (`expires_at` not after now), revision (older than the newest finished one is refused;
the same revision passes so that a repetition can be answered), and the values as in
network-cases.json. Unlike a configuration, a refusal is answered, with `reverted` and
`rejected_values`. Values that equal the ones in use are answered `applied` at once without a
trial, so that a message HA sends again after its own restart is harmless; the same revision
with other values is refused. While a trial runs a second message is refused.

**Trial.** The tablet keeps its stored values until the new ones are proven. It joins with the
candidate, and the candidate counts as working when a management session with Home Assistant
opens over it (`proof: "session"`); merely joining is not enough, because a wrong router or
DNS server still joins. The proof has 45 seconds. Then the tablet stores the candidate and
reports `applied`. On a failed join, a timeout, or a reset or power loss during the trial it is
back on the stored values and reports `reverted` with a reason: `no_association` (the network
could not be joined), `no_address` (joined, but no address came in time or the fixed one could
not be used), `no_home_assistant` (an address, but no session) or `rejected_values`. A Wi-Fi
trial breaks the session, so a result is never sent when it is decided. The tablet writes it to
storage, after writing `reverted` before the trial starts, and the next session that opens
reports it and then forgets it. The weaker proof `link` (the interface joined, has an address
and reaches HA over TCP bound to that interface) is for an interface that does not carry the
session. Only a board with a wired port has one, and that code has not run on a board yet.
A session proves a candidate only when it runs over one of the interfaces being changed.

`state` is what is in force after the result, per interface the tablet has: `mode`, `address`
(`null` without one), `ssid` for Wi-Fi and `carries_session`. It never holds a password. A
result is at most 768 bytes of JSON.

**HA's side.** HA matches a result by tablet and revision, not by session or operation,
because the answer to a Wi-Fi trial arrives on a new session and HA may have restarted. A
malformed result and one on a session that did not negotiate the messages end the session
like a bad acknowledgement; a result for an older revision, or for one HA never issued (HA
lost its storage), is ignored and acknowledged, because ending the session would make the
tablet report it again on every connection. A revision is at least the Unix time of its
change, so it still exceeds what a tablet finished before such a loss. HA sends one message at a time per tablet and waits up to 180 seconds for
the answer. After an answer it sends nothing again for that revision: a `reverted` revision is
not sent again until the administrator changes the values (N6), and an `applied` one is not
repeated. A `reverted` result opens a repair issue with the reason, which the next change of
the values or an `applied` result clears. The Wi-Fi password is kept in the integration's
private storage, is not an entity attribute, and is not logged; a profile carries credentials
only, because a profile would give one static address to every tablet in it.

## Firmware updates in HA

The integration side of D7: what HA does before it sends an `install`. The signed
manifest is specified in [003](003-firmware-manifest.md); the key list is the
build-time file `release-keys.json` inside the integration (a copy of
`protocol/release-keys.json`, checked equal by a test).

**Discovery.** HA is the only party that talks to GitHub. Every six hours (and
when the update entity is asked to refresh, at most every five minutes) it reads the
newest 20 releases of the repository, skips drafts and fetches `manifest.json` and
`manifest.json.sig` of each release it has not verified yet. A release counts only
when the signature verifies against the build-time keys, the manifest is valid, its
version equals the tag without `v`, its channel agrees with GitHub's prerelease flag
(`stable` is not a prerelease, `beta` is) and every image it names is a release asset
of the repository. A rejected release is skipped and logged; a failing list request
keeps the previous result. The tablet's `update_channel` selects the stream:
`stable` offers the newest stable release, `beta` the newest beta. A beta tablet is
not moved to a stable release that is newer; set the channel to `stable` when it
should follow.

**Fit.** A release is offered to a tablet only when its entry names the tablet's
board and hardware revision and its `partition_layout` equals the tablet's layout,
`min_integration_protocol` is at most the integration's protocol version and the
coprocessor demands nothing (`min_firmware` is `null`, because tablets do not report
the coprocessor firmware yet). The update entity states the reason when nothing fits.

**Cache.** Before an install HA downloads the application image of the offered
release, checks its size and SHA-256 against the signed entry and writes it with the
exact manifest and signature bytes to `<config>/njorun_firmware/<version>/`. Every
later read verifies the signature and the digest again; a failing directory is
deleted. HA keeps the three newest versions and every version with an open download
grant.

**Endpoint.** `GET|HEAD /api/njorun/firmware/<version>/<file>`, with `<file>` one
of `manifest.json`, `manifest.json.sig` and `app.bin` (the application image, whatever
its name in the release). The install's `url` is `/api/njorun/firmware/<version>`; the
tablet appends the three names. It needs
`Authorization: Bearer <token>` (never a query token). The token is the one in the
`install` message: it belongs to one install of one tablet, expires with the command
(`expires_at`), stops working as soon as that install is no longer waiting for the
tablet (result rejected, installed, rolled back) and is revoked when sending fails.
It is not consumed by a request: the tablet needs the three files and may resume the
image with `Range` requests, so one token covers any number of requests for those
files until it ends. HA answers 401 for every missing, unknown, expired or ended
token and 404 for another version or file. Responses are `Cache-Control: no-store`.
The URL in the command is built from HA's internal URL (Settings, System, Network),
which must therefore be the origin the tablet uses for its HA connection: the tablet
rejects an `install` with another origin as `malformed` and HA reports that rejection.

**Update entity.** Each tablet with an `ota` capability gets an `update` entity.
`installed_version` is the firmware version of the tablet's telemetry (the last one
seen while it is offline), `latest_version` the offer for its channel, progress
follows the install stages (download 0 to 85 %, verify to 90 %, write to 95 %,
reboot; the D1001 firmware sends no write stage) and the attributes carry the install state, a rejection reason and why no
release fits. The entity's install action installs the offer or, with a chosen
version, another release that fits; it never installs a version that is not newer
than the running one. A downgrade or a reinstall of the running version needs the
explicit flag: the service `njorun.install_firmware` (`version`, `allow_downgrade`).
Without the flag HA refuses before anything reaches the tablet. With it, HA sends
`downgrade: true` in the `install` message (the field is left out otherwise); the
tablet's own anti-rollback floor stays in force.

**Policy.** `update_policy` `manual` installs only on request. `automatic` installs
the offer for the tablet's channel when it is newer than the running version, the
tablet has a live session that negotiated `ota` and the local time is within two
hours after `update_time`; HA checks every five minutes. Each version is tried once
per tablet and HA run: a rejected or rolled-back automatic install is not repeated,
an administrator decides then.

## Configuration authority

`njorun/list`, `njorun/enroll` and `njorun/configure` require HA administrator
permission. `list` omits keys and session secrets. `configure` supports
`add_profile`, `edit_profile`, `delete_profile`, `set_overrides`, `assign`,
`remove_tablet` and `revoke`, with optimistic `expected_revision` validation.
Reassignment preserves overrides unless `clear_overrides` is explicitly true.
Standard HA entity services use HA's normal entity-control permissions and the
same validation/persistence path; they are not implicitly admin-only services.

Desired configuration, device-applied state and live availability are separate.
Profile edits affect all assigned tablets except overridden fields. Offline
members retain the desired revision and reconcile on reconnect. A disconnected
or revoked binding must not publish available entities or acknowledge settings.
A shared profile contains preferences, never a shared tablet credential.

The [default-settings fixture](../../protocol/fixtures/default-settings.json)
is checked by both Rust and Python tests. Configuration is bounded to 3072 JSON
bytes so the encrypted envelope fits the pairing library's 4096-byte plaintext
limit. The host state/registry limits are separate from eventual embedded RAM
qualification. Unsupported fields and stale revisions fail without mutation.

Home Assistant owns the visual preferences after pairing. `theme` selects light,
dark or automatic appearance. `light_color_scheme` and `dark_color_scheme`
independently select `njorun`, `graphite`, `warm` (Ember at night), `orange`, or
`porcelain` (Ink at night). `increased_contrast` and `reduced_motion` are
independent boolean preferences. Raw colour values are not part of the protocol.
`ui_scale` remains the separate 75–200 percent size control.

`entity_names` and `room_names` map stable IDs to panel-specific labels.
`room_icons` maps area IDs (or `unassigned`) to a bounded icon key:
`home`, `sofa`, `kitchen`, `bed`, `desk`, `bath`, `garage`, or `garden`.
Absent entries retain HA names and the inferred room icon. These preferences do
not rename HA entities. The existing complete-configuration byte limit still applies.

The legacy `color_scheme` field remains readable for migration. Old records
inherit it for both modes; legacy `high_contrast` becomes Njörun with increased
contrast. New profiles use explicit mode-specific fields. Older firmware rejects
unknown settings, so integration and firmware must be upgraded together.

## Compatibility and limits

Initial integration target: Home Assistant 2026.11.0. The Python Noise responder
uses `noiseprotocol==0.3.1` with HA's cryptography dependency; this is a prototype
interop candidate with no independent security audit claimed. Its internal
remote-static accessor is isolated in the transport adapter and must be reviewed
before production qualification. The Rust initiator remains Snow 0.10.0.

Basic dashboard state/control uses standard HA APIs, independently of this
extension. Registry sequence is a fallback order; an existing Home dashboard can
have its own frontend strategy overrides, which are not implied by registry
iteration. Device area inheritance must follow parent devices safely.

## Host connection lifecycle

The host subscribes to state changes before fetching registry/state snapshots.
Before publishing the initial ready dashboard, it applies already-buffered
state events in order, retaining unrelated management events for their own
handler. State timestamps and persisted deletion timestamps prevent stale
updates from overwriting newer values or resurrecting deleted entities.
Deferred subscription events are bounded by both 256 events and 8 MiB of
serialized JSON payload. Consuming events releases the corresponding budget;
overflow aborts the request and causes the runtime to reconnect. The byte limit
is a payload bound, not an exact bound on the JSON allocator's memory overhead.

An HA JSON ping every 15 seconds checks the live socket; requests have a
15-second response deadline. If HA initially rejects the management extension,
each heartbeat retries a fresh Noise handshake while the dashboard remains
available. This covers integration startup/reload after HA's socket is ready;
it does not reuse failed session keys or replay home-control actions.
TCP addresses share a 15-second connection budget
following DNS resolution, and TLS/WebSocket handshakes have socket read/write
timeouts. System DNS resolution is still synchronous and is not covered by this
budget. Redirects are rejected before HA credentials are transmitted. These are
host transport policies, not measured ESP-IDF timing guarantees.

The shared [validation cases](../../protocol/fixtures/settings-cases.json) exercise
both Python and Rust against the same settings inputs, including Unicode control
characters, unknown fields, duplicate IDs and numeric/time boundaries. The
3072-byte settings bound uses compact UTF-8 JSON in both implementations.

An active responder may end management with encrypted
`{type: "closed", protocol: 1, session_id, reason}` on its existing subscription.
Reasons are `expired`, `revoked`, `removed` or `unloaded`. The client verifies
protocol, session identity and the exact message shape before treating it as an
authenticated close. It rejects further management sends on that session and
reconnects with retained static pins and HA credentials. A new session after
revocation still requires an active binding; closing is not permission to enroll.
An authentication/replay failure also makes the client session terminal. No
home-control action is replayed during this recovery.


## Notification audio and assets

`notification_audio` settings map `info`, `success`, `warning`, `error` and `alarm` to
`{mode, sound, volume, interval_s}`. Modes are `mute`, `once`, `interval_until_read`; volume is
0–100 and interval 1–86400 seconds. Sound IDs select embedded tones or `custom:<asset-id>`.
Defaults are muted, and legacy peers without `notification_audio` capability receive settings
without this extension. Notification payloads remain independent of audio configuration.

Mounted storage offers live part `sounds`, strict chunked transfer commands and session-bound
`asset_status` frames. The [asset specification](../assets.md) defines the catalog, limits,
commit semantics, storage telemetry and future non-audio asset extension.
