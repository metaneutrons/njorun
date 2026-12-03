# Panel notifications

Njörun provides one shared in-memory notification center for connection problems, oversized
selections, failed actions and messages sent by Home Assistant automations. Its overlay does
not move the controls underneath. The counted information button opens the full, scrollable
message list in portrait and landscape. A short announcement shows the highest-priority unread
notice. Marking it read keeps it available in the center. Read HA messages and one-off action
errors have a separate Remove action; ongoing connection/selection warnings resolve with
their source condition.

Use `info` for general information, `success` for completion, `warning` for conditions needing
attention, `error` for failures, and `alarm` for urgent conditions. Errors and alarms remain
until explicitly removed or the panel restarts. Other severities can expire after a chosen
number of seconds, or use zero for persistence. A new/changed alarm wakes the display. There is no automatic subscription to every HA alarm/persistent notification.
Capable hardware can play the severity-specific audio configured in HA (see below).

## Home Assistant actions

The panel and integration must both include notification support. D1001 firmware advertises
the `notifications` live capability, which creates a notify entity for the panel. For a
development simulator, include `notifications` in the enrollment's `live` capabilities or
in the simulator credentials' explicitly reported capabilities.
Use its actual entity ID in Developer Tools → Actions or in an automation. The examples below
use `notify.living_room_notifications` as a placeholder, not a fixed entity name.

```yaml
action: njorun.notify
target:
  entity_id: notify.living_room_notifications
data:
  id: water.utility
  title: Wasser im Hauswirtschaftsraum
  message: Der Sensor neben der Waschmaschine meldet Wasser. Bitte prüfe den Raum.
  severity: alarm
  timeout_s: 0
```

The stable `id` updates the same message instead of adding duplicates. When the source condition
has resolved, an automation can remove it:

```yaml
action: njorun.dismiss_notification
target:
  entity_id: notify.living_room_notifications
data:
  id: water.utility
```

“Gelesen”/“Mark read” only marks the message as read locally. It does not reset the sensor,
disarm an alarm, silence a siren, or send a read event to HA. Removing the notification also
does not control the source entity. Automation conditions decide when removal is appropriate.

For a simple message, standard `notify.send_message` with `message` and optional `title`
creates an information notice that expires after 60 seconds. The custom action requires all
five fields shown above. IDs have 1–64 ASCII letters/digits or `_.:-`; title and message have
128-/1024-byte UTF-8 limits. Messages support plain text and line breaks, not HTML or actions.
`timeout_s` is 0–86400; `error`/`alarm` require 0.

Commands fail when the panel is offline, does not support notifications, rejects the content,
or its center is full. There is no offline delivery queue, durable history or reconnect replay.
Up to 12 HA messages can be retained alongside four reserved system slots. Read messages still
occupy a slot; clear them by ID when their condition has resolved. Errors are surfaced by the
HA action, and successful admission is not proof that a person has read the notice.

## Implementation and qualification

`app-core::notifications` owns validation, namespaces, replacement, capacity, expiry and priority.
The shared firmware/simulator presenter feeds the reusable `ui/notifications.slint` component. HA uses the
existing encrypted live-command channel; notification content never becomes display settings.

The D1001 firmware advertises notifications and confirms delivery only after admission into
the UI-owned center. Host tests exercise this actual adapter, its shared Slint presentation,
session cancellation and alarm wake behavior. Audio scheduling and storage are also exercised
with the actual firmware modules and a fake I2S sink. The simulator does not advertise a speaker
or asset partition. A disposable real Home Assistant instance additionally qualifies setup, upload, conversion,
signed/authenticated preview, rename and deletion. Physical speaker levels and board playback
still require device qualification; a cross-build alone does not establish those results.

```sh
cargo test -p njorun-app-core --lib notifications --locked
cargo test -p njorun-simulator --lib notifications --locked
cargo test -p njorun-simulator --features qualification --test native_interactions --locked
uv run --locked pytest tests/integration/test_notifications.py
```

The notification UI test writes real Slint software-rendered fixtures to
`target/notification-review`, including narrow landscape, portrait, light/dark and enlarged
interfaces, and exercises admission, reading, close, scrolling, alarm wake and unchanged card
targets. The [implementation plan](plans/012-header-and-notifications.md) defines the scope.

## Audio and custom sounds

In the integration options, configure notification audio per severity: `mute`, `once`, or
`interval_until_read`, a sound, volume 0–100, and repeat interval 1–86400 seconds. These settings
belong to HA profiles; individual tablets can override each field through their audio entities.
All types start muted after migration. Five original tones (`chime`, `success`, `warning`,
`error`, `alarm`) are embedded in firmware and consume no asset-partition space.

Intervals run from the start of a clip; clips never overlap. A higher-priority notice can
interrupt playback. Reading, removing, expiring or muting a notice stops its sound. “Read” is
local to the panel, not an acknowledgement of the alarm source in HA. A repeated identical
notification keeps its read/playback state; changed content reopens it.

The sound library in HA integration options accepts local uploads up to 10 MiB. HA's FFmpeg
installation converts supported WAV, MP3, FLAC, OGG, AAC/M4A and WebM audio to mono 16 kHz signed
16-bit PCM. A sound may be at most 30 seconds; longer clips are rejected rather than truncated.
The converted library holds up to 32 sounds, with rename, authenticated WAV preview and deletion.
A sound referenced by a profile, tablet override, applied configuration or pending configuration
must first be deselected, and the tablet must acknowledge the replacement before deletion.
Decoder availability depends on HA's FFmpeg installation; unsupported files produce an error.

Selected custom sounds are transferred over the existing paired encrypted session before the
configuration selecting them is sent. HA preflights the device's current capacity. Assets from
the last acknowledged configuration remain available until the replacement is acknowledged;
other obsolete cached sounds can be deleted and downloaded again from the HA library later.
Offline devices reconcile their cache on reconnect. A failed transfer never selects a partial
file. Built-in tones remain available if the data partition cannot be mounted.

HA exposes free asset bytes and uploadable audio seconds for storage-capable tablets. Seconds
are `max(0, free_bytes - 65536) / 32000`, rounded down: 32,000 bytes represent one second, and
64 KiB remain reserved for filesystem/catalog work. This is an estimate of additional total
sound duration, not a promise that a single clip longer than 30 seconds is accepted. Existing
and future non-audio assets share that capacity. See [asset storage](assets.md) for the on-device
layout and protocol.
