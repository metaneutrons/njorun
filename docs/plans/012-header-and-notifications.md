# Responsive headers and panel notifications

Decision state: implemented and simulator-qualified, 2026-11-16. Local implementation and simulator
qualification are complete; no deployment or physical D1001 qualification is included.
Follow-up [plan 013](013-notification-audio.md) adds the firmware adapter, audio and custom assets;
its scope supersedes the original firmware/audio exclusions below.
This repository uses versioned plans. GitHub tracking has not been requested.

## Outcome and baseline

At 100%, the 1280 × 800 room layout has a 634 px grid and four paginated card rows.
The default 960 × 600 desktop preview has only 434 px: three rows plus pagination
need 452 px. The low landscape header changes from 76 to 60 px, and the category
gap from 14 to 12 px. Cards remain 120 px high, separated by 14 px, with a 64 px pager.
Portrait retains its existing header heights and responsive navigation. Both orientations
elide long header titles, suppress redundant single-section headings, and avoid duplicate
Home actions without making navigation unreachable.

Previously, connection/selection warnings consumed layout height, and queue failures overwrote
the connection label. A shared notification center now presents these and HA-supplied notices
without moving card targets. It is independent of the dashboard, entity detail and transport.

## Contract

- N1: One bounded core center handles system and HA notices, with separate source namespaces,
  stable IDs, replacement, priority, expiry, reading and explicit removal. Capacity is 16,
  with at most 12 HA notices so local failures retain space. Full capacity rejects new notices;
  alarms are never silently evicted. Repeated identical notices do not restart their lifetime
  or re-open an already read notice.
- N2: Severity is info, success, warning, error or alarm. Error/alarm notices do not time out.
  Other notices may specify zero for persistence or 1–86400 seconds. IDs have 1–64 ASCII
  letters/digits or `_.:-`; title is nonblank and at most 128 UTF-8 bytes, message nonblank
  and at most 1024 bytes. Only message line feeds are allowed among control characters.
- N3: A bounded overlay announces the highest-priority unread notice; a counted, accessible
  action opens a scrollable center. Reading an alarm only marks the message as read; it never
  disarms, silences or resets an HA entity. Alarms wake the simulator display. No audio or
  critical-alert delivery guarantee is introduced. Notices remain readable in portrait,
  landscape, details, both themes and enlarged interface sizes.
- N4: HA entity actions `njorun.notify` and `njorun.dismiss_notification` use the existing
  authenticated, expiring command transport and the negotiated live part `notifications`.
  IDs update/remove matching HA notices. No offline queue, reconnect replay, disk persistence,
  automatic mirroring of all HA persistent notifications, or user-defined executable actions.
  The simulator confirms acceptance after the UI center admits a command; this is not a
  guarantee that a person has read it. Unsupported/offline/full outcomes are errors.
- N5: Notification capability is advertised only by adapters implementing the complete path.
  Existing physical firmware does not advertise it and receives no notification commands.
  Integration and simulator need the new capability vocabulary together. Existing dashboard
  actions and settings are separate and remain authoritative.

## Delivery and acceptance

1. Header: verify three paginated rows at 960 × 600, retained portrait navigation, long titles
   and single-/mixed-section headings with real Slint pointer/render fixtures.
2. Core and adapter: test validation, namespaces, priorities, replacement, expiry, duplicate
   command rejection, capacity, UI acceptance responses and recovery of system warnings.
3. HA: test capability gating, entity actions, field validation and runtime frames/results;
   document automation examples and the distinction between read, remove and alarm control.
4. Simulator: render portrait/landscape, long messages, enlarged text and dark mode; exercise
   overlay reading, scrolling, close and preserved card targets. Run relevant repository checks.

Remaining physical display/touch, firmware adapter and real HA deployment checks are explicit
follow-up work, not implied by simulator or stubbed HA test results. Rollback consists of
removing the capability and the local change; no settings or stored-data migration is required.

## Verification evidence

Final combined run: 351 Rust tests passed with `cargo test -p njorun-app-core
-p njorun-management -p njorun-simulator --all-features --locked`, including the existing
entity controls, media details, palette contrast and player visual matrices.

- Simulator library: 32 tests passed, including session-scoped cancellation and response deadlines,
  real software-rendered notification interactions, alarm wake, retained read state, full-capacity
  refusal, expired delivery, system recovery and scroll/close at 200% interface size.
- Native interactions: the complete fixture passed, including three card rows at 960 × 600,
  long-title clipping, mixed/single sections and Home access in short/narrow layouts.
- CLI: both startup/identity tests passed.
- HA integration: all 244 tests passed; Ruff and repository checks passed.
- `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` passed,
  as did workspace formatting and whitespace checks.
- Visual inspection: light landscape baseline, alarm announcement and scrolled 200% portrait
  match the intended geometry. Fixtures are written to `target/notification-review`.

Commands are scoped to authenticated session generations. Dropping a session cancels queued UI
admissions immediately; late receipts cannot consume a newer session's reused command ID.
Expiry replies remain deliverable during the HA result deadline and report `expired` explicitly.
